//! Pure text-editing helpers for comments, line manipulation, and multi-cursor matching.

use std::ops::Range;

use super::indentation::LineEnding;

/// A single atomic text replacement with the resulting byte selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub byte_range: Range<usize>,
    pub replacement: String,
    pub new_selection: Range<usize>,
}

/// Comment delimiters for a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentDelimiters {
    pub line: Option<&'static str>,
    pub block: Option<(&'static str, &'static str)>,
}

/// Return the comment delimiters for an editor language ID.
pub fn comment_delimiters(language: &str) -> CommentDelimiters {
    match language {
        "rust" | "c" | "cpp" | "typescript" | "tsx" | "javascript" | "go" | "java" | "scss"
        | "swift" | "csharp" | "proto" => CommentDelimiters {
            line: Some("//"),
            block: Some(("/*", "*/")),
        },
        "css" => CommentDelimiters {
            line: None,
            block: Some(("/*", "*/")),
        },
        "python" | "yaml" | "toml" | "bash" | "powershell" | "cmake" => CommentDelimiters {
            line: Some("#"),
            block: None,
        },
        "sql" => CommentDelimiters {
            line: Some("--"),
            block: Some(("/*", "*/")),
        },
        "html" | "markdown" => CommentDelimiters {
            line: None,
            block: Some(("<!--", "-->")),
        },
        _ => CommentDelimiters {
            line: None,
            block: None,
        },
    }
}

/// Return `(start, content_end)` byte offsets for each line in `text`,
/// excluding `\r\n` or `\n` from `content_end`.
fn line_bounds(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let content_end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            lines.push((start, content_end));
            start = i + 1;
        }
        i += 1;
    }
    lines.push((start, bytes.len()));
    lines
}

/// Find the 0-based line index containing `offset`.
fn line_index_at(bounds: &[(usize, usize)], offset: usize) -> usize {
    let idx = bounds.partition_point(|&(start, _)| start <= offset);
    idx.saturating_sub(1)
}

/// Return `(first_line, last_line)` inclusive for `selection`.
/// When `selection` is non-empty and ends right after a newline (column 0 of the
/// next line), that trailing line is excluded.
fn selected_line_range(
    text: &str,
    bounds: &[(usize, usize)],
    selection: Range<usize>,
) -> (usize, usize) {
    let first = line_index_at(bounds, selection.start);
    let mut last = line_index_at(bounds, selection.end);
    if !selection.is_empty()
        && selection.end > selection.start
        && text.as_bytes().get(selection.end - 1) == Some(&b'\n')
        && last > first
    {
        last -= 1;
    }
    (first, last)
}

/// Byte offset of the first non-whitespace byte in `line`, or `line.len()` if blank.
fn leading_ws_bytes(line: &str) -> usize {
    line.bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count()
}

/// Compute a single atomic edit that toggles line comments over the selected lines.
pub fn compute_toggle_line_comment(
    text: &str,
    selection: Range<usize>,
    language: &str,
) -> Option<TextEdit> {
    let delims = comment_delimiters(language);
    let prefix = delims.line?;

    let bounds = line_bounds(text);
    let (first, last) = selected_line_range(text, &bounds, selection.clone());
    let span_start = bounds[first].0;
    let span_end = bounds[last].1;

    let non_blank_indices: Vec<usize> = (first..=last)
        .filter(|&i| {
            let (s, e) = bounds[i];
            !text[s..e].trim().is_empty()
        })
        .collect();

    let all_commented = if non_blank_indices.is_empty() {
        let (s, e) = bounds[first];
        let line = &text[s..e];
        let ws = leading_ws_bytes(line);
        line[ws..].starts_with(prefix)
    } else {
        non_blank_indices.iter().all(|&i| {
            let (s, e) = bounds[i];
            let line = &text[s..e];
            let ws = leading_ws_bytes(line);
            line[ws..].starts_with(prefix)
        })
    };

    let min_indent = if non_blank_indices.is_empty() {
        0
    } else {
        non_blank_indices
            .iter()
            .map(|&i| {
                let (s, e) = bounds[i];
                leading_ws_bytes(&text[s..e])
            })
            .min()
            .unwrap_or(0)
    };

    let mut replacement = String::with_capacity(span_end - span_start + (last - first + 1) * 4);
    let mut new_start = selection.start;
    let mut new_end = selection.end;

    for i in first..=last {
        let (s, e) = bounds[i];
        if i > first {
            let prev_end = bounds[i - 1].1;
            replacement.push_str(&text[prev_end..s]);
        }
        let line = &text[s..e];
        let is_blank = line.trim().is_empty();
        let should_edit = !is_blank || non_blank_indices.is_empty();

        if !should_edit {
            replacement.push_str(line);
            continue;
        }

        if all_commented {
            let ws = leading_ws_bytes(line);
            if line[ws..].starts_with(prefix) {
                let after_prefix = ws + prefix.len();
                let remove_end = if line.as_bytes().get(after_prefix) == Some(&b' ') {
                    after_prefix + 1
                } else {
                    after_prefix
                };
                let removed = remove_end - ws;
                replacement.push_str(&line[..ws]);
                replacement.push_str(&line[remove_end..]);
                adjust_offset_remove(&mut new_start, s + ws, removed);
                adjust_offset_remove(&mut new_end, s + ws, removed);
            } else {
                replacement.push_str(line);
            }
        } else {
            let insert_col = min_indent.min(line.len());
            let inserted = format!("{prefix} ");
            replacement.push_str(&line[..insert_col]);
            replacement.push_str(&inserted);
            replacement.push_str(&line[insert_col..]);
            adjust_offset_insert(&mut new_start, s + insert_col, inserted.len());
            adjust_offset_insert(&mut new_end, s + insert_col, inserted.len());
        }
    }

    Some(TextEdit {
        byte_range: span_start..span_end,
        replacement,
        new_selection: new_start..new_end.max(new_start),
    })
}

/// Compute a single atomic edit that toggles block comments around `selection`.
pub fn compute_toggle_block_comment(
    text: &str,
    selection: Range<usize>,
    language: &str,
) -> Option<TextEdit> {
    let (open, close) = comment_delimiters(language).block?;

    // Check if the selection itself is wrapped with `open` ... `close`.
    let selected = &text[selection.clone()];
    let trimmed = selected.trim();
    if !selection.is_empty() && trimmed.starts_with(open) && trimmed.ends_with(close) {
        let open_rel = selected.find(open)?;
        let close_rel = selected.rfind(close)?;
        if open_rel + open.len() <= close_rel {
            let inner_start = open_rel + open.len();
            let inner_end = close_rel;
            let mut inner = &selected[inner_start..inner_end];
            if inner.starts_with(' ') && inner.ends_with(' ') && inner.len() >= 2 {
                inner = &inner[1..inner.len() - 1];
            }
            let replacement = format!(
                "{}{}{}",
                &selected[..open_rel],
                inner,
                &selected[close_rel + close.len()..]
            );
            let new_end = selection.start + replacement.len();
            return Some(TextEdit {
                byte_range: selection.clone(),
                replacement,
                new_selection: selection.start..new_end,
            });
        }
    }

    // Also check if `open` is immediately before `selection.start` and `close` is immediately after `selection.end`.
    let before = &text[..selection.start];
    let after = &text[selection.end..];
    if before.ends_with(open) && after.starts_with(close) {
        let byte_start = selection.start - open.len();
        let byte_end = selection.end + close.len();
        let replacement = selected.to_string();
        let new_end = byte_start + replacement.len();
        return Some(TextEdit {
            byte_range: byte_start..byte_end,
            replacement,
            new_selection: byte_start..new_end,
        });
    }

    if selection.is_empty() {
        let replacement = format!("{open}  {close}");
        let cursor = selection.start + open.len() + 1;
        Some(TextEdit {
            byte_range: selection,
            replacement,
            new_selection: cursor..cursor,
        })
    } else {
        let replacement = format!("{open}{selected}{close}");
        let new_start = selection.start + open.len();
        let new_end = new_start + selected.len();
        Some(TextEdit {
            byte_range: selection,
            replacement,
            new_selection: new_start..new_end,
        })
    }
}

fn adjust_offset_insert(offset: &mut usize, edit_pos: usize, len: usize) {
    if *offset >= edit_pos {
        *offset += len;
    }
}

fn adjust_offset_remove(offset: &mut usize, edit_pos: usize, len: usize) {
    if *offset > edit_pos {
        *offset = (*offset).saturating_sub(len).max(edit_pos);
    }
}

/// Compute a single atomic edit that moves the selected lines up by one line.
pub fn compute_move_lines_up(text: &str, selection: Range<usize>) -> Option<TextEdit> {
    let bounds = line_bounds(text);
    let (first, last) = selected_line_range(text, &bounds, selection.clone());
    if first == 0 {
        return None;
    }

    let (above_start, above_end) = bounds[first - 1];
    let (block_start, _) = bounds[first];
    let (_, block_end) = bounds[last];
    let sep = &text[above_end..block_start];
    let replacement = format!(
        "{}{}{}",
        &text[block_start..block_end],
        sep,
        &text[above_start..above_end]
    );
    let delta = block_start - above_start;
    let new_start = selection.start.saturating_sub(delta);
    let new_end = selection.end.saturating_sub(delta);

    Some(TextEdit {
        byte_range: above_start..block_end,
        replacement,
        new_selection: new_start..new_end.max(new_start),
    })
}

/// Compute a single atomic edit that moves the selected lines down by one line.
pub fn compute_move_lines_down(text: &str, selection: Range<usize>) -> Option<TextEdit> {
    let bounds = line_bounds(text);
    let (first, last) = selected_line_range(text, &bounds, selection.clone());
    if last + 1 >= bounds.len() {
        return None;
    }

    let (block_start, _) = bounds[first];
    let (_, block_end) = bounds[last];
    let (below_start, below_end) = bounds[last + 1];
    let sep = &text[block_end..below_start];
    let replacement = format!(
        "{}{}{}",
        &text[below_start..below_end],
        sep,
        &text[block_start..block_end]
    );
    let delta = below_end - block_end;

    Some(TextEdit {
        byte_range: block_start..below_end,
        replacement,
        new_selection: (selection.start + delta)..(selection.end + delta),
    })
}

/// Compute a single atomic edit that duplicates the selected lines above (`down = false`)
/// or below (`down = true`).
pub fn compute_duplicate_lines(
    text: &str,
    selection: Range<usize>,
    down: bool,
) -> Option<TextEdit> {
    let bounds = line_bounds(text);
    let (first, last) = selected_line_range(text, &bounds, selection.clone());
    let block_start = bounds[first].0;
    let block_end = bounds[last].1;
    let block = &text[block_start..block_end];
    let eol = if last + 1 < bounds.len() {
        &text[block_end..bounds[last + 1].0]
    } else if first > 0 {
        &text[bounds[first - 1].1..block_start]
    } else {
        match LineEnding::detect(text) {
            LineEnding::Crlf => "\r\n",
            LineEnding::Lf => "\n",
        }
    };

    let replacement = format!("{block}{eol}{block}");
    let delta = block.len() + eol.len();
    let new_selection = if down {
        (selection.start + delta)..(selection.end + delta)
    } else {
        selection
    };

    Some(TextEdit {
        byte_range: block_start..block_end,
        replacement,
        new_selection,
    })
}

/// Compute a single atomic edit that deletes the current or selected lines.
pub fn compute_delete_lines(text: &str, selection: Range<usize>) -> Option<TextEdit> {
    if text.is_empty() {
        return None;
    }
    let bounds = line_bounds(text);
    let (first, last) = selected_line_range(text, &bounds, selection);
    if last + 1 < bounds.len() {
        let del_start = bounds[first].0;
        let del_end = bounds[last + 1].0;
        Some(TextEdit {
            byte_range: del_start..del_end,
            replacement: String::new(),
            new_selection: del_start..del_start,
        })
    } else if first > 0 {
        let del_start = bounds[first - 1].1;
        let del_end = bounds[last].1;
        let cursor = bounds[first - 1].0;
        Some(TextEdit {
            byte_range: del_start..del_end,
            replacement: String::new(),
            new_selection: cursor..cursor,
        })
    } else {
        Some(TextEdit {
            byte_range: 0..text.len(),
            replacement: String::new(),
            new_selection: 0..0,
        })
    }
}

/// Compute a single atomic edit that inserts an indented new line below the cursor's line.
pub fn compute_insert_line_below(
    text: &str,
    cursor: usize,
    language: &str,
    tab_size: usize,
    insert_spaces: bool,
    auto_indent: bool,
) -> TextEdit {
    let bounds = line_bounds(text);
    let line_idx = line_index_at(&bounds, cursor.min(text.len()));
    let (line_start, line_end) = bounds[line_idx];
    let line = &text[line_start..line_end];
    let base_indent = &line[..leading_ws_bytes(line)];

    let extra = if auto_indent {
        let trimmed = line.trim_end();
        let opens_block = trimmed.ends_with('{')
            || trimmed.ends_with('(')
            || trimmed.ends_with('[')
            || (matches!(language, "python" | "yaml") && trimmed.ends_with(':'));
        if opens_block {
            if insert_spaces {
                " ".repeat(tab_size.max(1))
            } else {
                "\t".to_string()
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let eol = match LineEnding::detect(text) {
        LineEnding::Crlf => "\r\n",
        LineEnding::Lf => "\n",
    };
    let replacement = format!("{eol}{base_indent}{extra}");
    let new_cursor = line_end + replacement.len();
    TextEdit {
        byte_range: line_end..line_end,
        replacement,
        new_selection: new_cursor..new_cursor,
    }
}

/// Compute a single atomic edit that inserts an indented new line above the cursor's line.
pub fn compute_insert_line_above(
    text: &str,
    cursor: usize,
    language: &str,
    tab_size: usize,
    insert_spaces: bool,
    auto_indent: bool,
) -> TextEdit {
    let bounds = line_bounds(text);
    let line_idx = line_index_at(&bounds, cursor.min(text.len()));
    let (line_start, line_end) = bounds[line_idx];
    let line = &text[line_start..line_end];

    let indent = if auto_indent {
        if line_idx > 0 {
            let (prev_start, prev_end) = bounds[line_idx - 1];
            let prev_line = &text[prev_start..prev_end];
            let prev_trimmed = prev_line.trim_end();
            let opens_block = prev_trimmed.ends_with('{')
                || prev_trimmed.ends_with('(')
                || prev_trimmed.ends_with('[')
                || (matches!(language, "python" | "yaml") && prev_trimmed.ends_with(':'));
            if opens_block {
                let prev_indent = &prev_line[..leading_ws_bytes(prev_line)];
                let unit = if insert_spaces {
                    " ".repeat(tab_size.max(1))
                } else {
                    "\t".to_string()
                };
                format!("{prev_indent}{unit}")
            } else {
                line[..leading_ws_bytes(line)].to_string()
            }
        } else {
            line[..leading_ws_bytes(line)].to_string()
        }
    } else {
        String::new()
    };

    let eol = if line_idx + 1 < bounds.len() {
        &text[line_end..bounds[line_idx + 1].0]
    } else {
        default_eol(text)
    };
    let replacement = format!("{indent}{eol}");
    let new_cursor = line_start + indent.len();
    TextEdit {
        byte_range: line_start..line_start,
        replacement,
        new_selection: new_cursor..new_cursor,
    }
}

/// Compute the byte range for VS Code-style Select Line (`Mod+L`).
/// Repeated invocations when a full line (or lines) ending in a newline is already
/// selected extend the selection to include the following line.
pub fn compute_select_line(text: &str, selection: Range<usize>) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let bounds = line_bounds(text);
    let clamped_start = selection.start.min(text.len());
    let clamped_end = selection.end.min(text.len());
    let first = line_index_at(&bounds, clamped_start);
    let start = bounds[first].0;

    let mut last = line_index_at(&bounds, clamped_end);
    if clamped_end > clamped_start
        && text.as_bytes().get(clamped_end - 1) == Some(&b'\n')
        && last > first
    {
        last -= 1;
    }

    let line_full_end = if last + 1 < bounds.len() {
        bounds[last + 1].0
    } else {
        bounds[last].1
    };

    // If the selection already covers `[start..line_full_end]` exactly, extend by one line.
    if clamped_start == start && clamped_end == line_full_end && last + 1 < bounds.len() {
        let next = last + 1;
        let next_end = if next + 1 < bounds.len() {
            bounds[next + 1].0
        } else {
            bounds[next].1
        };
        start..next_end
    } else {
        start..line_full_end
    }
}

/// Compute a single atomic edit that joins the current line with the next line, or joins
/// all selected lines together, collapsing leading indentation into a single space.
pub fn compute_join_lines(text: &str, selection: Range<usize>) -> Option<TextEdit> {
    let bounds = line_bounds(text);
    let (first, sel_last) = selected_line_range(text, &bounds, selection);
    let last = if sel_last == first {
        if first + 1 >= bounds.len() {
            return None;
        }
        first + 1
    } else {
        sel_last
    };

    let span_start = bounds[first].0;
    let span_end = bounds[last].1;
    let mut joined = text[bounds[first].0..bounds[first].1].to_string();
    let mut first_join_cursor = joined.len();

    for (idx, &(s, e)) in bounds[first + 1..=last].iter().enumerate() {
        let next_trimmed = text[s..e].trim_start();
        if idx == 0 {
            first_join_cursor = span_start + joined.len();
        }
        if next_trimmed.is_empty() {
            continue;
        }
        if !joined.is_empty() && !joined.ends_with(|c: char| c.is_whitespace()) {
            joined.push(' ');
            if idx == 0 {
                first_join_cursor = span_start + joined.len();
            }
        }
        joined.push_str(next_trimmed);
    }

    let new_selection = if sel_last == first {
        first_join_cursor..first_join_cursor
    } else {
        span_start..(span_start + joined.len())
    };

    Some(TextEdit {
        byte_range: span_start..span_end,
        replacement: joined,
        new_selection,
    })
}

/// Compute a single atomic edit that sorts the selected lines (or the whole buffer when
/// `selection` is empty) ascending or descending, preserving line endings and keeping a
/// trailing newline at the end when sorting the whole buffer.
pub fn compute_sort_lines(
    text: &str,
    selection: Range<usize>,
    descending: bool,
) -> Option<TextEdit> {
    if text.is_empty() {
        return None;
    }
    let bounds = line_bounds(text);
    let (first, mut last) = if selection.is_empty() {
        let last_idx = bounds.len() - 1;
        // Exclude the virtual empty line after a trailing newline.
        let effective_last =
            if last_idx > 0 && text.ends_with('\n') && bounds[last_idx].0 == bounds[last_idx].1 {
                last_idx - 1
            } else {
                last_idx
            };
        (0, effective_last)
    } else {
        selected_line_range(text, &bounds, selection.clone())
    };
    if last <= first {
        return None;
    }
    last = last.min(bounds.len() - 1);

    let span_start = bounds[first].0;
    let span_end = bounds[last].1;
    let original_lines: Vec<&str> = (first..=last)
        .map(|i| {
            let (s, e) = bounds[i];
            &text[s..e]
        })
        .collect();
    let seps: Vec<&str> = (first..last)
        .map(|i| &text[bounds[i].1..bounds[i + 1].0])
        .collect();

    let mut sorted = original_lines.clone();
    sorted.sort_by(|a, b| {
        let ord = a
            .to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b));
        if descending { ord.reverse() } else { ord }
    });

    if sorted == original_lines {
        return None;
    }

    let mut replacement = String::with_capacity(span_end - span_start);
    for (i, line) in sorted.iter().enumerate() {
        replacement.push_str(line);
        if i < seps.len() {
            replacement.push_str(seps[i]);
        }
    }

    let new_selection = if selection.is_empty() {
        selection
    } else {
        span_start..span_end
    };

    Some(TextEdit {
        byte_range: span_start..span_end,
        replacement,
        new_selection,
    })
}

/// Add a cursor one line above (`direction < 0`) or below (`direction > 0`) the existing
/// selections, preserving column position (in chars) clamped to the target line length.
pub fn compute_add_cursor_vertical(
    text: &str,
    selections: &[(Range<usize>, bool)],
    direction: isize,
) -> Vec<(Range<usize>, bool)> {
    if selections.is_empty() || direction == 0 {
        return selections.to_vec();
    }
    let bounds = line_bounds(text);
    let mut added: Vec<(Range<usize>, bool)> = Vec::new();

    for (range, reversed) in selections {
        let cursor = if *reversed { range.start } else { range.end }.min(text.len());
        let line_idx = line_index_at(&bounds, cursor);
        let target_idx = if direction < 0 {
            if line_idx == 0 {
                continue;
            }
            line_idx.saturating_sub((-direction) as usize)
        } else {
            let next = line_idx + direction as usize;
            if next >= bounds.len() {
                continue;
            }
            next
        };
        let (src_start, _) = bounds[line_idx];
        let col_chars = text[src_start..cursor].chars().count();
        let (dst_start, dst_end) = bounds[target_idx];
        let dst_line = &text[dst_start..dst_end];
        let dst_offset = dst_start
            + dst_line
                .char_indices()
                .nth(col_chars)
                .map(|(i, _)| i)
                .unwrap_or(dst_line.len());
        added.push((dst_offset..dst_offset, false));
    }

    let mut out = selections.to_vec();
    for sel in added {
        if !out.iter().any(|existing| existing.0 == sel.0) {
            out.push(sel);
        }
    }
    out.sort_by_key(|(r, _)| (r.start, r.end));
    out
}

/// Find the smallest quoted string enclosing `selection` (returning inner and full ranges).
fn enclosing_string_ranges(text: &str, selection: &Range<usize>) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let q = bytes[i];
        if q == b'"' || q == b'\'' || q == b'`' {
            let open = i;
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    let close = i;
                    if open < selection.start && selection.end <= close {
                        out.push((open + 1)..close);
                    }
                    if open <= selection.start && selection.end <= close + 1 {
                        out.push(open..(close + 1));
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                break;
            }
            continue;
        }
        i += 1;
    }
    out
}

/// Compute the next strictly larger smart selection range around `selection`:
/// word -> string inner -> string outer -> bracket inner -> bracket outer ->
/// line content -> full line (with newline) -> entire document.
pub fn compute_expand_selection(
    text: &str,
    selection: Range<usize>,
    language: &str,
) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let start = selection.start.min(text.len());
    let end = selection.end.min(text.len());
    let current = start..end;
    let cur_len = current.end.saturating_sub(current.start);

    let mut candidates: Vec<Range<usize>> = Vec::new();

    if current.is_empty()
        && let Some(word) = word_range_at(text, current.start)
    {
        candidates.push(word);
    }

    candidates.extend(enclosing_string_ranges(text, &current));

    for pair in crate::brackets::scan_brackets(text, language) {
        if pair.open.end <= current.start && current.end <= pair.close.start {
            candidates.push(pair.open.end..pair.close.start);
        }
        if pair.open.start <= current.start && current.end <= pair.close.end {
            candidates.push(pair.open.start..pair.close.end);
        }
    }

    let bounds = line_bounds(text);
    let (first, last) = selected_line_range(text, &bounds, current.clone());
    let line_content = bounds[first].0..bounds[last].1;
    candidates.push(line_content);

    let line_full_end = if last + 1 < bounds.len() {
        bounds[last + 1].0
    } else {
        bounds[last].1
    };
    candidates.push(bounds[first].0..line_full_end);
    candidates.push(0..text.len());

    candidates
        .into_iter()
        .filter(|r| {
            r.start <= current.start
                && r.end >= current.end
                && r.end.saturating_sub(r.start) > cur_len
        })
        .min_by_key(|r| r.end.saturating_sub(r.start))
        .unwrap_or(0..text.len())
}

/// Bounded history stack for soft-undoing selections (`UndoCursor`) and shrinking
/// smart selections (`ShrinkSelection`).
#[derive(Debug, Clone, Default)]
pub struct SelectionHistory {
    entries: Vec<Vec<(Range<usize>, bool)>>,
    limit: usize,
}

impl SelectionHistory {
    pub fn new(limit: usize) -> Self {
        Self {
            entries: Vec::new(),
            limit: limit.max(1),
        }
    }

    pub fn push(&mut self, selections: Vec<(Range<usize>, bool)>) {
        if self.entries.last() == Some(&selections) {
            return;
        }
        if self.entries.len() >= self.limit {
            self.entries.remove(0);
        }
        self.entries.push(selections);
    }

    pub fn pop(&mut self) -> Option<Vec<(Range<usize>, bool)>> {
        self.entries.pop()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Result of copying or cutting full lines for empty-selection cursors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineClipboardEdit {
    /// Text to place on the clipboard (distinct touched lines in document order,
    /// preserving each line's ending; a trailing line without a newline receives
    /// the document's detected line ending).
    pub clipboard_text: String,
    /// Non-overlapping byte ranges to remove in ascending order (empty for copy).
    pub delete_ranges: Vec<Range<usize>>,
    /// Resulting empty cursor selections in the post-edit document (empty for copy).
    pub new_selections: Vec<Range<usize>>,
}

/// Result of pasting a line-copied clipboard entry above each touched line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinePasteEdit {
    /// `(byte_offset, text)` insertions in ascending document order.
    pub insertions: Vec<(usize, String)>,
    /// Resulting cursor selections in the post-edit document, preserving columns.
    pub new_selections: Vec<Range<usize>>,
}

fn default_eol(text: &str) -> &'static str {
    match LineEnding::detect(text) {
        LineEnding::Crlf => "\r\n",
        LineEnding::Lf => "\n",
    }
}

/// Distinct line indices touched by `selections` in ascending document order.
/// Returns `None` if `text` or `selections` is empty or any selection is non-empty.
fn empty_selection_line_indices(
    text: &str,
    bounds: &[(usize, usize)],
    selections: &[Range<usize>],
) -> Option<Vec<usize>> {
    if text.is_empty() || selections.is_empty() || selections.iter().any(|s| !s.is_empty()) {
        return None;
    }
    let mut lines: Vec<usize> = selections
        .iter()
        .map(|s| line_index_at(bounds, s.start.min(text.len())))
        .collect();
    lines.sort_unstable();
    lines.dedup();
    Some(lines)
}

fn build_line_clipboard_text(text: &str, bounds: &[(usize, usize)], lines: &[usize]) -> String {
    let eol = default_eol(text);
    let mut out = String::new();
    for &idx in lines {
        let (line_start, line_end) = bounds[idx];
        if idx + 1 < bounds.len() {
            out.push_str(&text[line_start..bounds[idx + 1].0]);
        } else {
            out.push_str(&text[line_start..line_end]);
            out.push_str(eol);
        }
    }
    out
}

/// Compute the clipboard text for an empty-selection line Copy (`Ctrl/Cmd+C`).
/// Returns `None` when the file is empty or any selection is non-empty.
pub fn compute_line_copy(text: &str, selections: &[Range<usize>]) -> Option<LineClipboardEdit> {
    let bounds = line_bounds(text);
    let lines = empty_selection_line_indices(text, &bounds, selections)?;
    Some(LineClipboardEdit {
        clipboard_text: build_line_clipboard_text(text, &bounds, &lines),
        delete_ranges: Vec::new(),
        new_selections: Vec::new(),
    })
}

/// Compute the clipboard text, deletions, and resulting cursors for an empty-selection
/// line Cut (`Ctrl/Cmd+X`). Returns `None` when the file is empty or any selection is non-empty.
pub fn compute_line_cut(text: &str, selections: &[Range<usize>]) -> Option<LineClipboardEdit> {
    let bounds = line_bounds(text);
    let lines = empty_selection_line_indices(text, &bounds, selections)?;
    let clipboard_text = build_line_clipboard_text(text, &bounds, &lines);

    // Group consecutive line indices into contiguous runs so adjacent deletions
    // (including runs that reach EOF) produce one clean byte range each.
    let mut delete_ranges = Vec::new();
    let mut raw_cursors = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let first = lines[i];
        let mut last = first;
        while i + 1 < lines.len() && lines[i + 1] == last + 1 {
            i += 1;
            last = lines[i];
        }
        i += 1;

        if last + 1 < bounds.len() {
            let del_start = bounds[first].0;
            let del_end = bounds[last + 1].0;
            delete_ranges.push(del_start..del_end);
            raw_cursors.push(del_start);
        } else if first > 0 {
            let del_start = bounds[first - 1].1;
            let del_end = bounds[last].1;
            delete_ranges.push(del_start..del_end);
            raw_cursors.push(bounds[first - 1].0);
        } else {
            delete_ranges.push(0..text.len());
            raw_cursors.push(0);
        }
    }

    // Map each run's cursor into the post-edit document coordinates.
    let mut new_selections = Vec::with_capacity(raw_cursors.len());
    let mut removed_before = 0usize;
    let mut del_idx = 0usize;
    for pos in raw_cursors {
        while del_idx < delete_ranges.len() && delete_ranges[del_idx].end <= pos {
            removed_before += delete_ranges[del_idx].end - delete_ranges[del_idx].start;
            del_idx += 1;
        }
        let adjusted = pos.saturating_sub(removed_before);
        new_selections.push(adjusted..adjusted);
    }

    Some(LineClipboardEdit {
        clipboard_text,
        delete_ranges,
        new_selections,
    })
}

/// Compute insertions and resulting cursors for pasting a line-copied clipboard entry
/// above each touched line while preserving cursor column offsets.
/// Returns `None` if `selections` is empty, any selection is non-empty, or `pasted` is empty.
pub fn compute_line_paste(
    text: &str,
    selections: &[Range<usize>],
    pasted: &str,
) -> Option<LinePasteEdit> {
    if selections.is_empty() || selections.iter().any(|s| !s.is_empty()) || pasted.is_empty() {
        return None;
    }
    let bounds = line_bounds(text);
    let inserted = if pasted.ends_with('\n') {
        pasted.to_string()
    } else {
        format!("{pasted}{}", default_eol(text))
    };

    let mut line_indices: Vec<usize> = selections
        .iter()
        .map(|s| line_index_at(&bounds, s.start.min(text.len())))
        .collect();
    line_indices.sort_unstable();
    line_indices.dedup();

    let insertions: Vec<(usize, String)> = line_indices
        .iter()
        .map(|&idx| (bounds[idx].0, inserted.clone()))
        .collect();

    let mut orig_cursors: Vec<usize> = selections.iter().map(|s| s.start.min(text.len())).collect();
    orig_cursors.sort_unstable();
    orig_cursors.dedup();

    let new_selections = orig_cursors
        .into_iter()
        .map(|cursor| {
            let line_idx = line_index_at(&bounds, cursor);
            let line_start = bounds[line_idx].0;
            let added = insertions
                .iter()
                .filter(|(offset, _)| *offset <= line_start)
                .map(|(_, s)| s.len())
                .sum::<usize>();
            let adjusted = cursor + added;
            adjusted..adjusted
        })
        .collect();

    Some(LinePasteEdit {
        insertions,
        new_selections,
    })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Find the byte range of the identifier/word at or immediately before `offset`.
pub fn word_range_at(text: &str, offset: usize) -> Option<Range<usize>> {
    let offset = offset.min(text.len());
    let anchor = if text[offset..].chars().next().is_some_and(is_word_char) {
        offset
    } else if let Some((idx, ch)) = text[..offset].char_indices().next_back()
        && is_word_char(ch)
    {
        idx
    } else {
        return None;
    };

    let start = text[..anchor]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_word_char(c))
        .last()
        .map(|(idx, _)| idx)
        .unwrap_or(anchor);

    let end = anchor
        + text[anchor..]
            .char_indices()
            .take_while(|&(_, c)| is_word_char(c))
            .last()
            .map(|(idx, c)| idx + c.len_utf8())
            .unwrap_or(0);

    (start < end).then_some(start..end)
}

/// Find the next occurrence of `needle` starting at `from_offset`, wrapping around to `0..from_offset`.
pub fn next_occurrence(
    text: &str,
    needle: &str,
    from_offset: usize,
    exclude: Range<usize>,
) -> Option<Range<usize>> {
    if needle.is_empty() || from_offset > text.len() {
        return None;
    }
    if let Some(rel) = text[from_offset..].find(needle) {
        let start = from_offset + rel;
        let range = start..start + needle.len();
        if range != exclude {
            return Some(range);
        }
    }
    if let Some(start) = text[..from_offset].find(needle) {
        let range = start..start + needle.len();
        if range != exclude {
            return Some(range);
        }
    }
    None
}

/// Find all non-overlapping occurrences of `needle` in `text`.
pub fn all_occurrences(text: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    text.match_indices(needle)
        .map(|(start, _)| start..start + needle.len())
        .collect()
}

/// Return the `(line_start, content_end)` byte range for the logical line containing `offset`,
/// excluding `\r\n` or `\n` from `content_end`.
fn logical_line_at(text: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(text.len());
    let bounds = line_bounds(text);
    let idx = line_index_at(&bounds, clamped);
    bounds[idx]
}

/// Compute the target byte offset for VS Code-style Smart Home on the line containing `cursor`.
///
/// - When soft wrap is active and `visual_line_start` is a wrapped continuation row
///   (`visual_start > line_start`), the first press stops at `visual_start`, and a second press
///   already at `visual_start` proceeds to the logical Smart Home position.
/// - On an indented line, pressing Home moves to the first non-whitespace byte of the line;
///   pressing Home again while already there toggles to column 0 (and back on subsequent presses).
/// - On empty or whitespace-only lines, Home moves to column 0 of the current line.
/// - Never jumps to document offset 0 from another line.
pub fn smart_home_target(text: &str, cursor: usize, visual_line_start: Option<usize>) -> usize {
    let cursor = cursor.min(text.len());
    let (line_start, line_end) = logical_line_at(text, cursor);

    if let Some(vs) = visual_line_start
        && vs > line_start
        && vs <= line_end
        && cursor != vs
    {
        return vs;
    }

    let line = &text[line_start..line_end];
    let ws_len = leading_ws_bytes(line);
    if ws_len == line.len() {
        return line_start;
    }

    let first_non_ws = line_start + ws_len;
    if cursor == first_non_ws {
        line_start
    } else {
        first_non_ws
    }
}

/// Compute the target byte offset for Smart End on the line containing `cursor`.
///
/// - When soft wrap is active and `visual_line_end` is before `line_end`, the first press stops
///   at `visual_line_end`, and a second press already there moves to the logical line end
///   (excluding `\r\n` or `\n`).
/// - Never jumps to the end of the document from another line.
pub fn smart_end_target(text: &str, cursor: usize, visual_line_end: Option<usize>) -> usize {
    let cursor = cursor.min(text.len());
    let (line_start, line_end) = logical_line_at(text, cursor);

    if let Some(ve) = visual_line_end
        && ve >= line_start
        && ve < line_end
        && cursor != ve
    {
        return ve;
    }

    line_end
}

fn apply_nav_target(
    selection: &(Range<usize>, bool),
    target: usize,
    extend: bool,
) -> (Range<usize>, bool) {
    if !extend {
        return (target..target, false);
    }
    let anchor = if selection.1 {
        selection.0.end
    } else {
        selection.0.start
    };
    if target < anchor {
        (target..anchor, true)
    } else if target > anchor {
        (anchor..target, false)
    } else {
        (anchor..anchor, false)
    }
}

/// Apply VS Code-style Smart Home to one or more `(range, is_reversed)` selections.
///
/// `visual_line_starts` supplies an optional soft-wrapped visual line start per selection
/// (entries past the end default to `None`).
pub fn compute_smart_home_selections(
    text: &str,
    selections: &[(Range<usize>, bool)],
    extend: bool,
    visual_line_starts: &[Option<usize>],
) -> Vec<(Range<usize>, bool)> {
    selections
        .iter()
        .enumerate()
        .map(|(i, sel)| {
            let cursor = if sel.1 { sel.0.start } else { sel.0.end };
            let visual_start = visual_line_starts.get(i).copied().flatten();
            let target = smart_home_target(text, cursor, visual_start);
            apply_nav_target(sel, target, extend)
        })
        .collect()
}

/// Apply Smart End to one or more `(range, is_reversed)` selections.
///
/// `visual_line_ends` supplies an optional soft-wrapped visual line end per selection
/// (entries past the end default to `None`).
pub fn compute_smart_end_selections(
    text: &str,
    selections: &[(Range<usize>, bool)],
    extend: bool,
    visual_line_ends: &[Option<usize>],
) -> Vec<(Range<usize>, bool)> {
    selections
        .iter()
        .enumerate()
        .map(|(i, sel)| {
            let cursor = if sel.1 { sel.0.start } else { sel.0.end };
            let visual_end = visual_line_ends.get(i).copied().flatten();
            let target = smart_end_target(text, cursor, visual_end);
            apply_nav_target(sel, target, extend)
        })
        .collect()
}

#[cfg(test)]
#[allow(
    clippy::single_range_in_vec_init,
    reason = "single-element Range slices represent one byte selection in line-edit tests"
)]
mod tests {
    use super::*;

    #[test]
    fn toggle_line_comment_single_and_multiline_preserves_indent() {
        let src = "fn main() {\n    let a = 1;\n    let b = 2;\n}\n";
        let start = src.find("let a").unwrap();
        let end = src.find("2;").unwrap() + 2;

        let edit = compute_toggle_line_comment(src, start..end, "rust").unwrap();
        let mut out = src.to_string();
        out.replace_range(edit.byte_range.clone(), &edit.replacement);
        assert_eq!(
            out,
            "fn main() {\n    // let a = 1;\n    // let b = 2;\n}\n"
        );

        // Toggling again uncomments cleanly.
        let edit2 = compute_toggle_line_comment(&out, edit.new_selection.clone(), "rust").unwrap();
        let mut out2 = out.clone();
        out2.replace_range(edit2.byte_range, &edit2.replacement);
        assert_eq!(out2, src);
    }

    #[test]
    fn toggle_line_comment_uses_language_delimiters() {
        let py = "  x = 1\n";
        let e_py = compute_toggle_line_comment(py, 3..3, "python").unwrap();
        assert_eq!(e_py.replacement, "  # x = 1");

        let sql = "SELECT 1;\n";
        let e_sql = compute_toggle_line_comment(sql, 0..0, "sql").unwrap();
        assert_eq!(e_sql.replacement, "-- SELECT 1;");

        assert_eq!(compute_toggle_line_comment("{}", 0..0, "json"), None);
    }

    #[test]
    fn toggle_block_comment_wraps_and_unwraps() {
        let src = "let x = foo + bar;";
        let start = src.find("foo").unwrap();
        let end = start + 3;

        let edit = compute_toggle_block_comment(src, start..end, "rust").unwrap();
        let mut out = src.to_string();
        out.replace_range(edit.byte_range, &edit.replacement);
        assert_eq!(out, "let x = /*foo*/ + bar;");

        // Toggling with inner selection unwraps it.
        let edit2 = compute_toggle_block_comment(&out, edit.new_selection, "rust").unwrap();
        let mut out2 = out.clone();
        out2.replace_range(edit2.byte_range, &edit2.replacement);
        assert_eq!(out2, src);

        // HTML uses <!-- -->
        let html = "<div>hi</div>";
        let e_html = compute_toggle_block_comment(html, 0..html.len(), "html").unwrap();
        assert_eq!(e_html.replacement, "<!--<div>hi</div>-->");
    }

    #[test]
    fn move_lines_up_and_down_preserves_selection() {
        let src = "one\ntwo\nthree";
        let edit_up = compute_move_lines_up(src, 4..7).unwrap();
        let mut out = src.to_string();
        out.replace_range(edit_up.byte_range, &edit_up.replacement);
        assert_eq!(out, "two\none\nthree");
        assert_eq!(&out[edit_up.new_selection.clone()], "two");

        assert_eq!(compute_move_lines_up("one\ntwo", 1..1), None);

        let edit_down = compute_move_lines_down(&out, edit_up.new_selection).unwrap();
        let mut out2 = out.clone();
        out2.replace_range(edit_down.byte_range, &edit_down.replacement);
        assert_eq!(out2, src);
        assert_eq!(&out2[edit_down.new_selection], "two");

        assert_eq!(compute_move_lines_down("one\ntwo", 5..5), None);
    }

    #[test]
    fn duplicate_lines_up_and_down() {
        let src = "alpha\nbeta\ngamma";
        let down = compute_duplicate_lines(src, 6..10, true).unwrap();
        let mut out = src.to_string();
        out.replace_range(down.byte_range, &down.replacement);
        assert_eq!(out, "alpha\nbeta\nbeta\ngamma");
        assert_eq!(down.new_selection, 11..15);

        let up = compute_duplicate_lines(src, 6..10, false).unwrap();
        let mut out_up = src.to_string();
        out_up.replace_range(up.byte_range, &up.replacement);
        assert_eq!(out_up, "alpha\nbeta\nbeta\ngamma");
        assert_eq!(up.new_selection, 6..10);
    }

    #[test]
    fn delete_lines_handles_middle_and_last_line() {
        let src = "a\nb\nc";
        let del_mid = compute_delete_lines(src, 2..2).unwrap();
        let mut out = src.to_string();
        out.replace_range(del_mid.byte_range, &del_mid.replacement);
        assert_eq!(out, "a\nc");
        assert_eq!(del_mid.new_selection, 2..2);

        let del_last = compute_delete_lines(&out, 2..2).unwrap();
        let mut out2 = out.clone();
        out2.replace_range(del_last.byte_range, &del_last.replacement);
        assert_eq!(out2, "a");
        assert_eq!(del_last.new_selection, 0..0);
    }

    #[test]
    fn insert_line_below_indents_from_anywhere_on_line() {
        let src = "    if ok {\nlet x = 1;";
        let edit = compute_insert_line_below(src, 6, "rust", 4, true, true);
        let mut out = src.to_string();
        out.replace_range(edit.byte_range, &edit.replacement);
        assert_eq!(out, "    if ok {\n        \nlet x = 1;");
        assert_eq!(edit.new_selection, 20..20);
    }

    #[test]
    fn word_and_occurrence_helpers() {
        let src = "let foo = foo + bar(foo);";
        assert_eq!(word_range_at(src, 5), Some(4..7));
        assert_eq!(next_occurrence(src, "foo", 7, 4..7), Some(10..13));
        assert_eq!(next_occurrence(src, "foo", 23, 20..23), Some(4..7));
        assert_eq!(all_occurrences(src, "foo"), vec![4..7, 10..13, 20..23]);
    }

    fn apply_deletions(src: &str, delete_ranges: &[Range<usize>]) -> String {
        let mut out = src.to_string();
        for r in delete_ranges.iter().rev() {
            out.replace_range(r.clone(), "");
        }
        out
    }

    fn apply_insertions(src: &str, insertions: &[(usize, String)]) -> String {
        let mut out = src.to_string();
        for (offset, text) in insertions.iter().rev() {
            out.insert_str(*offset, text);
        }
        out
    }

    #[test]
    fn line_copy_handles_lf_crlf_last_line_empty_and_non_empty_selection() {
        // Empty file returns None.
        assert_eq!(compute_line_copy("", &[0..0]), None);

        // Non-empty selection returns None (normal copy takes over).
        assert_eq!(compute_line_copy("alpha\nbeta\n", &[1..3]), None);
        assert_eq!(compute_line_copy("alpha\nbeta\n", &[0..0, 6..8]), None);

        // LF: first line, middle line, last line without trailing newline.
        let lf = "alpha\nbeta\ngamma";
        assert_eq!(
            compute_line_copy(lf, &[2..2]).unwrap().clipboard_text,
            "alpha\n"
        );
        assert_eq!(
            compute_line_copy(lf, &[7..7]).unwrap().clipboard_text,
            "beta\n"
        );
        assert_eq!(
            compute_line_copy(lf, &[13..13]).unwrap().clipboard_text,
            "gamma\n"
        );

        // Single-line file without trailing newline.
        assert_eq!(
            compute_line_copy("only", &[2..2]).unwrap().clipboard_text,
            "only\n"
        );

        // CRLF: preserves \r\n including on last line without trailing newline.
        let crlf = "alpha\r\nbeta\r\ngamma";
        assert_eq!(
            compute_line_copy(crlf, &[2..2]).unwrap().clipboard_text,
            "alpha\r\n"
        );
        assert_eq!(
            compute_line_copy(crlf, &[9..9]).unwrap().clipboard_text,
            "beta\r\n"
        );
        assert_eq!(
            compute_line_copy(crlf, &[15..15]).unwrap().clipboard_text,
            "gamma\r\n"
        );

        // Blank line with newline copies its newline.
        assert_eq!(
            compute_line_copy("a\n\nb", &[2..2]).unwrap().clipboard_text,
            "\n"
        );
    }

    #[test]
    fn line_copy_multi_cursor_sorts_and_deduplicates() {
        let src = "one\ntwo\nthree\nfour";
        // Cursors in reverse order, two on line 1 ("two"), one on line 3 ("four").
        let edit = compute_line_copy(src, &[16..16, 6..6, 4..4]).unwrap();
        assert_eq!(edit.clipboard_text, "two\nfour\n");
        assert!(edit.delete_ranges.is_empty());
        assert!(edit.new_selections.is_empty());
    }

    #[test]
    fn line_cut_handles_lf_crlf_first_middle_last_and_empty() {
        assert_eq!(compute_line_cut("", &[0..0]), None);
        assert_eq!(compute_line_cut("alpha\nbeta", &[1..3]), None);

        // LF middle line.
        let lf = "alpha\nbeta\ngamma";
        let mid = compute_line_cut(lf, &[8..8]).unwrap();
        assert_eq!(mid.clipboard_text, "beta\n");
        assert_eq!(apply_deletions(lf, &mid.delete_ranges), "alpha\ngamma");
        assert_eq!(mid.new_selections, vec![6..6]);

        // LF first line.
        let first = compute_line_cut(lf, &[2..2]).unwrap();
        assert_eq!(first.clipboard_text, "alpha\n");
        assert_eq!(apply_deletions(lf, &first.delete_ranges), "beta\ngamma");
        assert_eq!(first.new_selections, vec![0..0]);

        // LF last line without trailing newline moves cursor to preceding line.
        let last = compute_line_cut(lf, &[13..13]).unwrap();
        assert_eq!(last.clipboard_text, "gamma\n");
        assert_eq!(apply_deletions(lf, &last.delete_ranges), "alpha\nbeta");
        assert_eq!(last.new_selections, vec![6..6]);

        // Single-line file without trailing newline.
        let single = compute_line_cut("only", &[1..1]).unwrap();
        assert_eq!(single.clipboard_text, "only\n");
        assert_eq!(apply_deletions("only", &single.delete_ranges), "");
        assert_eq!(single.new_selections, vec![0..0]);

        // CRLF last line without trailing newline.
        let crlf = "a\r\nb\r\nc";
        let crlf_last = compute_line_cut(crlf, &[6..6]).unwrap();
        assert_eq!(crlf_last.clipboard_text, "c\r\n");
        assert_eq!(apply_deletions(crlf, &crlf_last.delete_ranges), "a\r\nb");
        assert_eq!(crlf_last.new_selections, vec![3..3]);
    }

    #[test]
    fn line_cut_multi_cursor_deduplicates_and_handles_adjacent_and_disjoint_runs() {
        // Two cursors on line 1, one on line 3.
        let src = "one\ntwo\nthree\nfour\nfive";
        let edit = compute_line_cut(src, &[14..14, 5..5, 6..6]).unwrap();
        assert_eq!(edit.clipboard_text, "two\nfour\n");
        assert_eq!(
            apply_deletions(src, &edit.delete_ranges),
            "one\nthree\nfive"
        );
        assert_eq!(edit.new_selections, vec![4..4, 10..10]);

        // Adjacent run at EOF (lines 1 and 2 of "a\nb\nc").
        let eof_src = "a\nb\nc";
        let eof_edit = compute_line_cut(eof_src, &[2..2, 4..4]).unwrap();
        assert_eq!(eof_edit.clipboard_text, "b\nc\n");
        assert_eq!(apply_deletions(eof_src, &eof_edit.delete_ranges), "a");
        assert_eq!(eof_edit.new_selections, vec![0..0]);
    }

    #[test]
    fn line_paste_inserts_above_preserving_column_and_respects_non_empty_selection() {
        let src = "alpha\nbeta\ngamma";
        // Non-empty selection returns None so normal paste replaces selection.
        assert_eq!(compute_line_paste(src, &[6..10], "XXX\n"), None);

        // Cursor on line 1 ("be|ta", byte 8, col 2).
        let edit = compute_line_paste(src, &[8..8], "XXX\n").unwrap();
        assert_eq!(
            apply_insertions(src, &edit.insertions),
            "alpha\nXXX\nbeta\ngamma"
        );
        // Cursor stays on "be|ta" (offset 8 + 4 = 12).
        assert_eq!(edit.new_selections, vec![12..12]);

        // Multi-cursor: two cursors on the same line only insert once, both keep column.
        let dup = compute_line_paste(src, &[7..7, 9..9], "XXX\n").unwrap();
        assert_eq!(
            apply_insertions(src, &dup.insertions),
            "alpha\nXXX\nbeta\ngamma"
        );
        assert_eq!(dup.new_selections, vec![11..11, 13..13]);

        // Multi-cursor: distinct lines each get the line inserted above.
        let multi = compute_line_paste(src, &[2..2, 13..13], "Z\n").unwrap();
        assert_eq!(
            apply_insertions(src, &multi.insertions),
            "Z\nalpha\nbeta\nZ\ngamma"
        );
        assert_eq!(multi.new_selections, vec![4..4, 17..17]);

        // CRLF clipboard inserted above preserves CRLF and shifts cursor correctly.
        let crlf = "alpha\r\nbeta\r\n";
        let crlf_edit = compute_line_paste(crlf, &[9..9], "NEW\r\n").unwrap();
        assert_eq!(
            apply_insertions(crlf, &crlf_edit.insertions),
            "alpha\r\nNEW\r\nbeta\r\n"
        );
        assert_eq!(crlf_edit.new_selections, vec![14..14]);
    }

    #[test]
    fn smart_home_toggles_between_first_non_whitespace_and_column_zero() {
        // Second line starts at byte 6: "    let x = 1;"
        let src = "line0\n    let x = 1;\nline2";
        let line_start = 6;
        let first_non_ws = 10;

        // From middle of line -> first non-whitespace (never doc offset 0).
        assert_eq!(smart_home_target(src, 15, None), first_non_ws);
        // Pressing Home again while at first non-whitespace -> column 0 of current line.
        assert_eq!(smart_home_target(src, first_non_ws, None), line_start);
        // Pressing Home again while at column 0 -> back to first non-whitespace.
        assert_eq!(smart_home_target(src, line_start, None), first_non_ws);
        // From inside leading indentation -> first non-whitespace.
        assert_eq!(smart_home_target(src, line_start + 2, None), first_non_ws);

        // Tabs count as indentation too.
        let tabs = "a\n\t\tfoo";
        assert_eq!(smart_home_target(tabs, 6, None), 4);
        assert_eq!(smart_home_target(tabs, 4, None), 2);
        assert_eq!(smart_home_target(tabs, 2, None), 4);

        // Non-indented line always lands on column 0.
        assert_eq!(smart_home_target(src, 24, None), 21);
        assert_eq!(smart_home_target(src, 21, None), 21);
    }

    #[test]
    fn smart_home_handles_empty_whitespace_only_crlf_and_utf8_lines() {
        // Empty line stays at line start.
        let empty = "a\n\nb";
        assert_eq!(smart_home_target(empty, 2, None), 2);

        // Whitespace-only line goes to column 0 of that line.
        let ws_only = "a\n    \nb";
        assert_eq!(smart_home_target(ws_only, 6, None), 2);
        assert_eq!(smart_home_target(ws_only, 4, None), 2);
        assert_eq!(smart_home_target(ws_only, 2, None), 2);

        // CRLF line endings.
        let crlf = "first\r\n  café\r\nend";
        let line_start = 7;
        let first_non_ws = 9;
        let line_end = 14; // "café" is 5 UTF-8 bytes
        assert_eq!(smart_home_target(crlf, line_end, None), first_non_ws);
        assert_eq!(smart_home_target(crlf, first_non_ws, None), line_start);
        assert_eq!(smart_home_target(crlf, line_start, None), first_non_ws);
    }

    #[test]
    fn smart_home_and_end_respect_soft_wrap_visual_boundaries_first() {
        let src = "a\n    hello world wrapped line\nz";
        // Logical line 1: start=2, first_non_ws=6, end=30.
        // Suppose it wraps into [2..16) and [16..30).
        // Home on row 1 stops at visual start (16) first, then first_non_ws (6), then col 0 (2).
        assert_eq!(smart_home_target(src, 22, Some(16)), 16);
        assert_eq!(smart_home_target(src, 16, Some(16)), 6);
        assert_eq!(smart_home_target(src, 6, Some(2)), 2);
        assert_eq!(smart_home_target(src, 2, Some(2)), 6);

        // End on row 0 stops at visual end (16) first, then logical end (30), never doc end (32).
        assert_eq!(smart_end_target(src, 8, Some(16)), 16);
        assert_eq!(smart_end_target(src, 16, Some(16)), 30);
        assert_eq!(smart_end_target(src, 30, Some(30)), 30);

        // End without soft wrap goes straight to logical line end (excluding CRLF).
        let crlf = "one\r\ntwo\r\nthree";
        assert_eq!(smart_end_target(crlf, 5, None), 8);
        assert_eq!(smart_end_target(crlf, 8, None), 8);
    }

    #[test]
    fn smart_home_and_end_extend_shrink_and_support_multiple_cursors() {
        let src = "  alpha\n    beta\n";
        // Single cursor Shift+Home from end of line 0 (7) with empty selection:
        // selects from first non-ws (2) to anchor (7), reversed.
        let s1 = compute_smart_home_selections(src, &[(7..7, false)], true, &[None]);
        assert_eq!(s1, vec![(2..7, true)]);

        // Pressing Shift+Home again extends to column 0 (0..7, reversed).
        let s2 = compute_smart_home_selections(src, &s1, true, &[None]);
        assert_eq!(s2, vec![(0..7, true)]);

        // Pressing Shift+Home again shrinks back to first non-ws (2..7, reversed).
        let s3 = compute_smart_home_selections(src, &s2, true, &[None]);
        assert_eq!(s3, vec![(2..7, true)]);

        // Forward selection (anchor=0, active=7) pressing Shift+Home collapses toward anchor (0..2).
        let s4 = compute_smart_home_selections(src, &[(0..7, false)], true, &[None]);
        assert_eq!(s4, vec![(0..2, false)]);

        // Multiple cursors: line 0 at 7, line 1 at 16.
        let multi =
            compute_smart_home_selections(src, &[(7..7, false), (16..16, false)], true, &[None]);
        assert_eq!(multi, vec![(2..7, true), (12..16, true)]);

        // Shift+End from inside line 0 (4) and inside line 1 (13).
        let multi_end =
            compute_smart_end_selections(src, &[(4..4, false), (13..13, false)], true, &[None]);
        assert_eq!(multi_end, vec![(4..7, false), (13..16, false)]);

        // Non-extending Home collapses selection to target.
        let collapsed = compute_smart_home_selections(src, &[(3..7, false)], false, &[None]);
        assert_eq!(collapsed, vec![(2..2, false)]);
    }

    #[test]
    fn insert_line_above_indents_and_preserves_line_endings() {
        let src = "fn main() {\n    let x = 1;\n}\n";
        let cursor = src.find("let").unwrap() + 2;
        let edit = compute_insert_line_above(src, cursor, "rust", 4, true, true);
        let mut out = src.to_string();
        out.replace_range(edit.byte_range, &edit.replacement);
        assert_eq!(out, "fn main() {\n    \n    let x = 1;\n}\n");
        assert_eq!(edit.new_selection, 16..16);

        // First line of CRLF document preserves CRLF.
        let crlf = "  alpha\r\n  beta\r\n";
        let edit_crlf = compute_insert_line_above(crlf, 4, "plaintext", 4, true, true);
        let mut out_crlf = crlf.to_string();
        out_crlf.replace_range(edit_crlf.byte_range, &edit_crlf.replacement);
        assert_eq!(out_crlf, "  \r\n  alpha\r\n  beta\r\n");
        assert_eq!(edit_crlf.new_selection, 2..2);

        // With auto_indent disabled, inserts unindented blank line.
        let edit_no_indent = compute_insert_line_above(src, cursor, "rust", 4, true, false);
        let mut out_no_indent = src.to_string();
        out_no_indent.replace_range(edit_no_indent.byte_range, &edit_no_indent.replacement);
        assert_eq!(out_no_indent, "fn main() {\n\n    let x = 1;\n}\n");
        assert_eq!(edit_no_indent.new_selection, 12..12);
    }

    #[test]
    fn select_line_selects_full_line_and_extends_on_repeat() {
        let src = "alpha\nbeta\ngamma";
        let s1 = compute_select_line(src, 2..2);
        assert_eq!(&src[s1.clone()], "alpha\n");

        // Pressing again extends to include the next line.
        let s2 = compute_select_line(src, s1);
        assert_eq!(&src[s2.clone()], "alpha\nbeta\n");

        // Pressing again extends to the last line (no trailing newline).
        let s3 = compute_select_line(src, s2);
        assert_eq!(&src[s3.clone()], "alpha\nbeta\ngamma");

        // Repeating at EOF is idempotent.
        assert_eq!(compute_select_line(src, s3.clone()), s3);

        // CRLF preserves \r\n in selected line.
        let crlf = "one\r\ntwo\r\n";
        let c1 = compute_select_line(crlf, 1..1);
        assert_eq!(&crlf[c1.clone()], "one\r\n");
        let c2 = compute_select_line(crlf, c1);
        assert_eq!(&crlf[c2], "one\r\ntwo\r\n");
    }

    #[test]
    fn join_lines_collapses_indentation_and_handles_selection_and_crlf() {
        let src = "let x =\n    1 +\n    2;\n";
        let e1 = compute_join_lines(src, 2..2).unwrap();
        let mut out = src.to_string();
        out.replace_range(e1.byte_range, &e1.replacement);
        assert_eq!(out, "let x = 1 +\n    2;\n");

        // Multi-line selection joins all selected lines into one.
        let e2 = compute_join_lines(src, 0..src.len() - 1).unwrap();
        let mut out2 = src.to_string();
        out2.replace_range(e2.byte_range, &e2.replacement);
        assert_eq!(out2, "let x = 1 + 2;\n");

        // CRLF join strips \r\n cleanly.
        let crlf = "foo\r\n    bar\r\n";
        let e_crlf = compute_join_lines(crlf, 0..0).unwrap();
        let mut out_crlf = crlf.to_string();
        out_crlf.replace_range(e_crlf.byte_range, &e_crlf.replacement);
        assert_eq!(out_crlf, "foo bar\r\n");

        // Single line has nothing to join.
        assert_eq!(compute_join_lines("only", 1..1), None);
    }

    #[test]
    fn sort_lines_ascending_and_descending_preserves_crlf_and_trailing_newline() {
        let src = "cherry\napple\nbanana\n";
        let asc = compute_sort_lines(src, 0..0, false).unwrap();
        let mut out = src.to_string();
        out.replace_range(asc.byte_range, &asc.replacement);
        assert_eq!(out, "apple\nbanana\ncherry\n");

        // Sorting already-sorted text returns None.
        assert_eq!(compute_sort_lines(&out, 0..0, false), None);

        let desc = compute_sort_lines(&out, 0..0, true).unwrap();
        let mut out_desc = out.clone();
        out_desc.replace_range(desc.byte_range, &desc.replacement);
        assert_eq!(out_desc, "cherry\nbanana\napple\n");

        // Sorting a selected range only touches those lines (preserving CRLF).
        let crlf = "header\r\nc\r\na\r\nb\r\nfooter\r\n";
        let sel_start = crlf.find("c\r\n").unwrap();
        let sel_end = crlf.find("footer").unwrap();
        let partial = compute_sort_lines(crlf, sel_start..sel_end, false).unwrap();
        let mut out_partial = crlf.to_string();
        out_partial.replace_range(partial.byte_range, &partial.replacement);
        assert_eq!(out_partial, "header\r\na\r\nb\r\nc\r\nfooter\r\n");
    }

    #[test]
    fn add_cursor_vertical_preserves_column_and_deduplicates() {
        let src = "alpha\nhi\ngamma";
        let down = compute_add_cursor_vertical(src, &[(4..4, false)], 1);
        // Line 1 ("hi") is shorter, so col 4 clamps to end of "hi" (offset 8).
        assert_eq!(down, vec![(4..4, false), (8..8, false)]);

        // Adding another cursor below adds on "gamma" too.
        let down2 = compute_add_cursor_vertical(src, &down, 1);
        assert_eq!(down2, vec![(4..4, false), (8..8, false), (11..11, false)]);

        // Adding above from line 0 does nothing extra.
        assert_eq!(
            compute_add_cursor_vertical(src, &[(2..2, false)], -1),
            vec![(2..2, false)]
        );
    }

    #[test]
    fn expand_selection_grows_word_string_bracket_line_and_document() {
        let src = "fn f() {\n    call(\"hello\")\n}\n";
        let cursor = src.find("ell").unwrap();

        let s1 = compute_expand_selection(src, cursor..cursor, "rust");
        assert_eq!(&src[s1.clone()], "hello");

        let s2 = compute_expand_selection(src, s1, "rust");
        assert_eq!(&src[s2.clone()], "\"hello\"");

        let s3 = compute_expand_selection(src, s2, "rust");
        assert_eq!(&src[s3.clone()], "(\"hello\")");

        let s4 = compute_expand_selection(src, s3, "rust");
        assert_eq!(&src[s4.clone()], "    call(\"hello\")");

        let s5 = compute_expand_selection(src, s4, "rust");
        assert_eq!(&src[s5.clone()], "    call(\"hello\")\n");

        let s6 = compute_expand_selection(src, s5, "rust");
        assert_eq!(&src[s6.clone()], "\n    call(\"hello\")\n");

        let s7 = compute_expand_selection(src, s6, "rust");
        assert_eq!(&src[s7.clone()], "{\n    call(\"hello\")\n}");

        let s8 = compute_expand_selection(src, s7, "rust");
        assert_eq!(&src[s8.clone()], "fn f() {\n    call(\"hello\")\n}");

        let s9 = compute_expand_selection(src, s8, "rust");
        assert_eq!(s9, 0..src.len());
    }

    #[test]
    fn selection_history_pushes_pops_and_bounds() {
        let mut h = SelectionHistory::new(2);
        assert!(h.is_empty());
        h.push(vec![(0..0, false)]);
        h.push(vec![(0..0, false)]); // dedup adjacent
        h.push(vec![(1..2, false)]);
        h.push(vec![(3..4, false)]); // evicts (0..0)
        assert_eq!(h.pop(), Some(vec![(3..4, false)]));
        assert_eq!(h.pop(), Some(vec![(1..2, false)]));
        assert_eq!(h.pop(), None);
        assert!(h.is_empty());
    }
}
