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

    /// The string sequence for this line ending.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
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

/// Indentation style inferred from a buffer's leading whitespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedIndentation {
    pub insert_spaces: bool,
    pub tab_size: u16,
}

const DETECT_MAX_LINES: usize = 1000;

/// Inspect leading indentation in `text` to infer tabs vs spaces and indent width (`2`, `4`, or
/// `8`). Returns `None` when there are no indented lines to learn from.
pub fn detect_indentation(text: &str, default_tab_size: u16) -> Option<DetectedIndentation> {
    let default_tab_size = match default_tab_size {
        2 | 4 | 8 => default_tab_size,
        _ => 4,
    };
    let mut tab_lines = 0usize;
    let mut space_lines = 0usize;
    let mut prev_spaces: Option<usize> = None;
    let mut diff_2 = 0usize;
    let mut diff_4 = 0usize;
    let mut diff_8 = 0usize;
    let mut abs_2_only = 0usize;
    let mut abs_4_only = 0usize;
    let mut abs_8 = 0usize;

    for line in text.lines().take(DETECT_MAX_LINES) {
        let trimmed_start = line.trim_start_matches([' ', '\t']);
        if trimmed_start.is_empty() {
            continue;
        }
        let prefix = &line[..line.len() - trimmed_start.len()];
        if prefix.is_empty() {
            prev_spaces = Some(0);
            continue;
        }
        if prefix.starts_with('\t') {
            tab_lines += 1;
            prev_spaces = None;
            continue;
        }
        // Only count pure space indentation of length >= 2 (ignore 1-space comment alignments).
        if !prefix.bytes().all(|b| b == b' ') {
            continue;
        }
        let count = prefix.len();
        if count < 2 {
            continue;
        }
        space_lines += 1;
        if let Some(prev) = prev_spaces {
            let diff = count.abs_diff(prev);
            match diff {
                2 => diff_2 += 1,
                4 => diff_4 += 1,
                8 => diff_8 += 1,
                _ => {}
            }
        }
        if count % 8 == 0 {
            abs_8 += 1;
        } else if count % 4 == 0 {
            abs_4_only += 1;
        } else if count % 2 == 0 {
            abs_2_only += 1;
        }
        prev_spaces = Some(count);
    }

    if tab_lines == 0 && space_lines == 0 {
        return None;
    }

    if tab_lines > space_lines {
        return Some(DetectedIndentation {
            insert_spaces: false,
            tab_size: default_tab_size,
        });
    }

    let tab_size = if diff_2 > 0 && diff_2 >= diff_4 && diff_2 >= diff_8 {
        2
    } else if diff_8 > 0 && diff_8 > diff_4 && diff_8 > diff_2 {
        8
    } else if diff_4 > 0 {
        4
    } else if abs_2_only > 0 {
        2
    } else if abs_8 > 0 && abs_4_only == 0 {
        8
    } else {
        4
    };

    Some(DetectedIndentation {
        insert_spaces: true,
        tab_size,
    })
}

/// Convert leading indentation of every line in `text` to spaces or tabs.
/// Returns `None` when the text is already formatted that way.
pub fn convert_indentation(
    text: &str,
    from_tab_size: usize,
    to_insert_spaces: bool,
    to_tab_size: usize,
) -> Option<String> {
    let from_tab = from_tab_size.max(1);
    let to_tab = to_tab_size.max(1);
    let mut out = String::with_capacity(text.len());
    let mut changed = false;

    for segment in text.split_inclusive('\n') {
        let (body, eol) = if let Some(stripped) = segment.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = segment.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (segment, "")
        };

        let prefix_len = body
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let prefix = &body[..prefix_len];
        let rest = &body[prefix_len..];

        if prefix.is_empty() {
            out.push_str(body);
            out.push_str(eol);
            continue;
        }

        let mut cols = 0usize;
        for b in prefix.bytes() {
            if b == b'\t' {
                cols += from_tab - (cols % from_tab);
            } else {
                cols += 1;
            }
        }

        let new_prefix = if to_insert_spaces {
            let scaled = if from_tab != to_tab {
                (cols / from_tab) * to_tab + (cols % from_tab)
            } else {
                cols
            };
            " ".repeat(scaled)
        } else {
            let tabs = cols / to_tab;
            let rem = cols % to_tab;
            let mut s = String::with_capacity(tabs + rem);
            for _ in 0..tabs {
                s.push('\t');
            }
            for _ in 0..rem {
                s.push(' ');
            }
            s
        };

        if new_prefix != prefix {
            changed = true;
        }
        out.push_str(&new_prefix);
        out.push_str(rest);
        out.push_str(eol);
    }

    changed.then_some(out)
}

/// Convert all line endings in `text` to `target`. Returns `None` when unchanged.
pub fn convert_line_endings(text: &str, target: LineEnding) -> Option<String> {
    let eol = target.as_str();
    let mut out = String::with_capacity(text.len());
    let mut changed = false;

    for segment in text.split_inclusive('\n') {
        if let Some(body) = segment.strip_suffix("\r\n") {
            out.push_str(body);
            out.push_str(eol);
            if target != LineEnding::Crlf {
                changed = true;
            }
        } else if let Some(body) = segment.strip_suffix('\n') {
            out.push_str(body);
            out.push_str(eol);
            if target != LineEnding::Lf {
                changed = true;
            }
        } else {
            out.push_str(segment);
        }
    }

    changed.then_some(out)
}

/// Strip trailing ASCII spaces and tabs before line endings and EOF.
/// Returns `None` when unchanged.
pub fn trim_trailing_whitespace(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;

    for segment in text.split_inclusive('\n') {
        let (body, eol) = if let Some(stripped) = segment.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = segment.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (segment, "")
        };
        let trimmed = body.trim_end_matches([' ', '\t']);
        if trimmed.len() != body.len() {
            changed = true;
        }
        out.push_str(trimmed);
        out.push_str(eol);
    }

    changed.then_some(out)
}

/// Ensure non-empty `text` ends with a trailing newline using `line_ending`.
/// Returns `None` when unchanged or empty.
pub fn insert_final_newline(text: &str, line_ending: LineEnding) -> Option<String> {
    if text.is_empty() || text.ends_with('\n') {
        return None;
    }
    let mut out = String::with_capacity(text.len() + line_ending.as_str().len());
    out.push_str(text);
    out.push_str(line_ending.as_str());
    Some(out)
}

/// Apply configured save-hygiene transforms in order (trim trailing whitespace, then insert
/// final newline). Returns `None` when neither transform modified `text`.
pub fn apply_save_hygiene(
    text: &str,
    trim_trailing: bool,
    insert_final: bool,
    line_ending: LineEnding,
) -> Option<String> {
    let mut current: Option<String> = None;
    if trim_trailing && let Some(trimmed) = trim_trailing_whitespace(text) {
        current = Some(trimmed);
    }
    if insert_final {
        let base = current.as_deref().unwrap_or(text);
        if let Some(with_newline) = insert_final_newline(base, line_ending) {
            current = Some(with_newline);
        }
    }
    current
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

/// Return the matching closing delimiter for surround-selection characters.
pub fn surround_pair_for(open: &str) -> Option<(&'static str, &'static str)> {
    match open {
        "(" => Some(("(", ")")),
        "[" => Some(("[", "]")),
        "{" => Some(("{", "}")),
        "\"" => Some(("\"", "\"")),
        "'" => Some(("'", "'")),
        "`" => Some(("`", "`")),
        _ => None,
    }
}

/// Return `true` when typing `'` at `cursor` in Rust is starting a lifetime
/// (such as `&'a`, `&mut 'a`, `<'static>`, `T: 'a`, `fn f<'a, 'b>`) rather than
/// a character literal.
pub fn is_rust_lifetime_context(text: &str, cursor: usize) -> bool {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return false;
    }
    let line_start = line_start_at(text, cursor);
    let trimmed = text[line_start..cursor].trim_end_matches([' ', '\t']);
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('&') || trimmed.ends_with('<') || trimmed.ends_with('+') {
        return true;
    }
    if trimmed.ends_with(':') && !trimmed.ends_with("::") {
        return true;
    }
    if let Some(before_mut) = trimmed.strip_suffix("mut") {
        let before_mut = before_mut.trim_end_matches([' ', '\t']);
        if before_mut.ends_with('&') {
            return true;
        }
    }
    if trimmed.ends_with(',') {
        // Inside generic parameter lists like `fn f<'a, 'b>`, `,` is preceded by an
        // unmatched `<` on the same line (not `['a', ...]` or `foo('a', ...)`).
        let mut angle_depth = 0usize;
        let mut paren_or_bracket_depth = 0usize;
        let bytes = trimmed.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'<' if paren_or_bracket_depth == 0 => {
                    // Ignore `<<` and `<=`.
                    if bytes.get(i + 1) != Some(&b'=') && bytes.get(i + 1) != Some(&b'<') {
                        angle_depth += 1;
                    }
                }
                b'>' if paren_or_bracket_depth == 0 => {
                    // Ignore `=>` and `->`.
                    if i == 0 || (bytes[i - 1] != b'=' && bytes[i - 1] != b'-') {
                        angle_depth = angle_depth.saturating_sub(1);
                    }
                }
                b'(' | b'[' | b'{' => paren_or_bracket_depth += 1,
                b')' | b']' | b'}' => {
                    paren_or_bracket_depth = paren_or_bracket_depth.saturating_sub(1)
                }
                b'=' => {
                    // `=` after generics (e.g. `let x: Vec<char> = ['a', `) resets angle context.
                    if bytes.get(i + 1) != Some(&b'>') {
                        angle_depth = 0;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        return angle_depth > 0 && paren_or_bracket_depth == 0;
    }
    false
}

/// Compute a surround-selection edit that wraps `sel` with `open` and `close`
/// while keeping the inner text selected.
pub fn compute_surround_edit(
    text: &str,
    sel: Range<usize>,
    open: &str,
    close: &str,
) -> Option<OutdentEdit> {
    if sel.start >= sel.end
        || sel.end > text.len()
        || !text.is_char_boundary(sel.start)
        || !text.is_char_boundary(sel.end)
    {
        return None;
    }
    let inner = &text[sel.start..sel.end];
    let replacement = format!("{open}{inner}{close}");
    let new_start = sel.start + open.len();
    let new_end = new_start + inner.len();
    Some(OutdentEdit {
        byte_range: sel,
        replacement,
        new_selection: new_start..new_end,
    })
}

/// Compute an electric closing-delimiter outdent when `closer` (`}`, `]`, or `)`)
/// is typed as the first non-whitespace character on an indented line.
pub fn compute_electric_outdent(
    text: &str,
    cursor: usize,
    closer: char,
    tab_size: usize,
) -> Option<OutdentEdit> {
    let expected_opener = match closer {
        '}' => '{',
        ']' => '[',
        ')' => '(',
        _ => return None,
    };
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let line_start = line_start_at(text, cursor);
    let prefix = &text[line_start..cursor];
    if prefix.is_empty() || !prefix.chars().all(|c| c == ' ' || c == '\t') {
        return None;
    }

    let target_indent = find_matching_opener_indent(&text[..line_start], expected_opener)
        .unwrap_or_else(|| {
            let remove = removable_indent_bytes(prefix, tab_size.max(1), true);
            &prefix[..prefix.len().saturating_sub(remove)]
        });

    if target_indent.len() >= prefix.len() {
        return None;
    }

    let replacement = format!("{target_indent}{closer}");
    let new_cursor = line_start + replacement.len();
    Some(OutdentEdit {
        byte_range: line_start..cursor,
        replacement,
        new_selection: new_cursor..new_cursor,
    })
}

/// Re-indent multi-line `pasted` text to match the destination line's indentation
/// at `sel.start`, returning `None` for single-line text.
pub fn reindent_pasted_text(buffer: &str, sel: Range<usize>, pasted: &str) -> Option<String> {
    if !pasted.contains('\n') || sel.start > buffer.len() || !buffer.is_char_boundary(sel.start) {
        return None;
    }
    let line_ending = LineEnding::detect(buffer);
    let eol = match line_ending {
        LineEnding::Lf => "\n",
        LineEnding::Crlf => "\r\n",
    };

    let line_start = line_start_at(buffer, sel.start);
    let line_end = buffer[line_start..]
        .find('\n')
        .map_or(buffer.len(), |rel| line_start + rel);
    let current_line = &buffer[line_start..line_end];
    let target_indent = leading_whitespace(current_line);
    let prefix_before_cursor = &buffer[line_start..sel.start];
    let cursor_at_col_zero = prefix_before_cursor.is_empty();

    let raw_lines: Vec<&str> = pasted
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();

    let min_indent = raw_lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| leading_whitespace(l).len())
        .min()
        .unwrap_or(0);

    let mut out_lines = Vec::with_capacity(raw_lines.len());
    for (idx, line) in raw_lines.iter().enumerate() {
        if line.trim().is_empty() {
            out_lines.push(String::new());
            continue;
        }
        let strip = min_indent.min(leading_whitespace(line).len());
        let stripped = &line[strip..];
        if idx == 0 && !cursor_at_col_zero {
            out_lines.push(stripped.to_string());
        } else {
            out_lines.push(format!("{target_indent}{stripped}"));
        }
    }

    Some(out_lines.join(eol))
}

fn leading_whitespace(line: &str) -> &str {
    let len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    &line[..len]
}

fn find_matching_opener_indent(prefix: &str, expected_opener: char) -> Option<&str> {
    let bytes = prefix.as_bytes();
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut line_start = 0usize;
    let mut i = 0usize;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut in_string = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
                line_start = i + 1;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if b == b'*' && bytes.get(i + 1) == Some(&b'/') {
                in_block_comment = false;
                i += 2;
                continue;
            }
            if b == b'\n' {
                line_start = i + 1;
            }
            i += 1;
            continue;
        }
        if in_string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            } else if b == b'\n' {
                line_start = i + 1;
            }
            i += 1;
            continue;
        }

        match b {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                in_line_comment = true;
                i += 2;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                in_block_comment = true;
                i += 2;
            }
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'\n' => {
                line_start = i + 1;
                i += 1;
            }
            b'{' | b'[' | b'(' => {
                stack.push((b as char, line_start));
                i += 1;
            }
            b'}' | b']' | b')' => {
                let opener = match b {
                    b'}' => '{',
                    b']' => '[',
                    _ => '(',
                };
                if let Some(pos) = stack.iter().rposition(|&(c, _)| c == opener) {
                    stack.truncate(pos);
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    stack
        .iter()
        .rev()
        .find(|&&(c, _)| c == expected_opener)
        .map(|&(_, opener_line_start)| leading_whitespace(&prefix[opener_line_start..]))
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

/// Returns `true` for HTML5 void elements that never have a closing tag.
pub fn is_html_void_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn supports_html_tag_auto_close(language: &str, path: &str) -> bool {
    language == "html" || path.ends_with(".jsx") || path.ends_with(".tsx")
}

fn is_jsx_path(path: &str) -> bool {
    path.ends_with(".jsx") || path.ends_with(".tsx")
}

fn find_unclosed_opening_tag(before: &str, jsx: bool) -> Option<(usize, &str)> {
    let min_start = before.len().saturating_sub(2048);
    let mut scan_start = min_start;
    while scan_start < before.len() && !before.is_char_boundary(scan_start) {
        scan_start += 1;
    }

    // Reject if inside an unclosed HTML comment `<!-- ...`.
    if !jsx
        && let Some(comment_start) = before.rfind("<!--")
        && before[comment_start + 4..].rfind("-->").is_none()
    {
        return None;
    }

    let bytes = before.as_bytes();
    let mut in_quote: Option<u8> = None;
    let mut i = bytes.len();
    let mut lt_pos = None;
    while i > scan_start {
        i -= 1;
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => in_quote = Some(b),
            b'>' => return None,
            b'<' => {
                lt_pos = Some(i);
                break;
            }
            _ => {}
        }
    }

    // Inside an unclosed quote, `>` is literal attribute text.
    if in_quote.is_some() {
        return None;
    }

    let lt_idx = lt_pos?;
    let inside = &before[lt_idx + 1..];
    if inside.is_empty()
        || inside.starts_with('/')
        || inside.starts_with('!')
        || inside.starts_with('?')
        || inside.trim_end().ends_with('/')
    {
        return None;
    }

    let tag_end = inside
        .find(|c: char| c.is_whitespace())
        .unwrap_or(inside.len());
    let tag_name = &inside[..tag_end];
    if tag_name.is_empty() {
        return None;
    }
    let mut tag_chars = tag_name.chars();
    let first = tag_chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let valid_rest =
        tag_chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || (jsx && (c == '.' || c == '_')));
    if !valid_rest {
        return None;
    }

    if !jsx && is_html_void_tag(tag_name) {
        return None;
    }

    if jsx {
        // Guard against TypeScript generics (`Vec<T>`, `useState<string>`, `Array<Foo>`):
        // when `<` is immediately preceded by an identifier char, `)`, or `]`, it is a
        // generic type argument list or comparison, not a JSX tag.
        if lt_idx > 0 {
            let prev = before[..lt_idx].chars().next_back()?;
            if prev.is_alphanumeric() || matches!(prev, '_' | ')' | ']') {
                return None;
            }
        }
        // Also reject `<script>` / `<style>` check not needed for JSX; for HTML we check below.
    } else {
        // Reject if inside `<script>` or `<style>` body.
        let lower_prefix = before[..lt_idx].to_ascii_lowercase();
        for raw_tag in ["script", "style"] {
            let open_needle = format!("<{raw_tag}");
            let close_needle = format!("</{raw_tag}");
            if let Some(open_pos) = lower_prefix.rfind(&open_needle) {
                let after_open = &lower_prefix[open_pos + open_needle.len()..];
                if after_open
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || c == '>')
                    && let Some(gt_rel) = after_open.find('>')
                {
                    let content_start = open_pos + open_needle.len() + gt_rel + 1;
                    lower_prefix[content_start..].rfind(&close_needle)?;
                }
            }
        }
    }

    Some((lt_idx, tag_name))
}

/// Computes an atomic edit that inserts `></tag>` when typing `>` at `cursor`
/// closes an opening HTML or JSX/TSX tag, placing the cursor between `>` and `<`.
pub fn compute_html_auto_close_tag(
    text: &str,
    cursor: usize,
    language: &str,
    path: &str,
) -> Option<OutdentEdit> {
    if !supports_html_tag_auto_close(language, path)
        || cursor > text.len()
        || !text.is_char_boundary(cursor)
    {
        return None;
    }
    let jsx = is_jsx_path(path);
    let (_, tag_name) = find_unclosed_opening_tag(&text[..cursor], jsx)?;

    let after = &text[cursor..];
    if after.starts_with('>') {
        return None;
    }
    let expected_close = format!("</{tag_name}>");
    if jsx {
        if after.starts_with(&expected_close) {
            return None;
        }
    } else if after.len() >= expected_close.len()
        && after[..expected_close.len()].eq_ignore_ascii_case(&expected_close)
    {
        return None;
    }

    let replacement = format!("></{tag_name}>");
    let new_cursor = cursor + 1;
    Some(OutdentEdit {
        byte_range: cursor..cursor,
        replacement,
        new_selection: new_cursor..new_cursor,
    })
}

/// Computes an atomic edit that splits `<tag>|</tag>` across three lines with an
/// indented middle line when `Enter` is pressed between matching HTML/JSX tags.
pub fn compute_html_enter_between_tags(
    text: &str,
    cursor: usize,
    language: &str,
    path: &str,
    tab_size: usize,
    insert_spaces: bool,
) -> Option<OutdentEdit> {
    if !supports_html_tag_auto_close(language, path)
        || cursor == 0
        || cursor > text.len()
        || !text.is_char_boundary(cursor)
    {
        return None;
    }
    let before = &text[..cursor];
    if !before.ends_with('>') {
        return None;
    }
    let jsx = is_jsx_path(path);
    let (_, tag_name) = find_unclosed_opening_tag(&before[..before.len() - 1], jsx)?;

    let after = &text[cursor..];
    let expected_close = format!("</{tag_name}>");
    let matches_close = if jsx {
        after.starts_with(&expected_close)
    } else {
        after.len() >= expected_close.len()
            && after[..expected_close.len()].eq_ignore_ascii_case(&expected_close)
    };
    if !matches_close {
        return None;
    }

    let line_start = line_start_at(text, cursor);
    let base_indent = leading_whitespace(&text[line_start..cursor]);
    let extra = if insert_spaces {
        " ".repeat(tab_size.max(1))
    } else {
        "\t".to_string()
    };
    let eol = match LineEnding::detect(text) {
        LineEnding::Crlf => "\r\n",
        LineEnding::Lf => "\n",
    };
    let replacement = format!("{eol}{base_indent}{extra}{eol}{base_indent}");
    let new_cursor = cursor + eol.len() + base_indent.len() + extra.len();
    Some(OutdentEdit {
        byte_range: cursor..cursor,
        replacement,
        new_selection: new_cursor..new_cursor,
    })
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

    #[test]
    fn rust_lifetime_context_distinguishes_lifetimes_from_char_literals() {
        assert!(is_rust_lifetime_context("fn f(x: &", 9));
        assert!(is_rust_lifetime_context("fn f(x: &mut ", 13));
        assert!(is_rust_lifetime_context("struct S<", 9));
        assert!(is_rust_lifetime_context("fn f<'a, ", 9));
        assert!(is_rust_lifetime_context("fn f<T: ", 8));
        assert!(is_rust_lifetime_context("fn f<T: Send + ", 15));

        assert!(!is_rust_lifetime_context("let c = ", 8));
        assert!(!is_rust_lifetime_context("foo(", 4));
        assert!(!is_rust_lifetime_context("let a = [", 9));
        assert!(!is_rust_lifetime_context("match x { 1 => ", 15));
        assert!(!is_rust_lifetime_context("let x: Vec<char> = ['a', ", 25));
    }

    #[test]
    fn surround_edit_wraps_selection_and_keeps_inner_selected() {
        let text = "hello world";
        let edit = compute_surround_edit(text, 6..11, "(", ")").expect("surround");
        assert_eq!(edit.byte_range, 6..11);
        assert_eq!(edit.replacement, "(world)");
        assert_eq!(edit.new_selection, 7..12);

        assert_eq!(compute_surround_edit(text, 6..6, "(", ")"), None);
    }

    #[test]
    fn electric_outdent_aligns_closing_brace_to_opener_line() {
        let text = "fn main() {\n    if true {\n        \n";
        let cursor = text.len() - 1; // after 8 spaces on line 3
        let edit = compute_electric_outdent(text, cursor, '}', 4).expect("electric outdent");
        assert_eq!(edit.byte_range, 26..34);
        assert_eq!(edit.replacement, "    }");
        assert_eq!(edit.new_selection, 31..31);

        // Non-blank prefix before cursor does not trigger electric outdent.
        let non_blank = "fn main() {\n    foo ";
        assert_eq!(
            compute_electric_outdent(non_blank, non_blank.len(), '}', 4),
            None
        );
    }

    #[test]
    fn reindent_pasted_text_aligns_multiline_to_target_indent() {
        let buffer = "fn main() {\n    \n}";
        let cursor = 16; // after "    " on line 2
        let pasted = "        if true {\n            work();\n        }";
        let result = reindent_pasted_text(buffer, cursor..cursor, pasted).expect("reindent");
        assert_eq!(result, "if true {\n        work();\n    }");

        // Single-line paste returns None (paste verbatim).
        assert_eq!(
            reindent_pasted_text(buffer, cursor..cursor, "work();"),
            None
        );
    }

    #[test]
    fn html_auto_close_tag_inserts_closing_tag_and_skips_void_or_generics() {
        let edit = compute_html_auto_close_tag("<div class=\"card\"", 17, "html", "index.html")
            .expect("auto-close div");
        assert_eq!(edit.replacement, "></div>");
        assert_eq!(edit.new_selection, 18..18);

        // Void tags and self-closing tags do not auto-close.
        assert_eq!(
            compute_html_auto_close_tag("<img src=\"a.png\"", 16, "html", "index.html"),
            None
        );
        assert_eq!(
            compute_html_auto_close_tag("<br", 3, "html", "index.html"),
            None
        );
        assert_eq!(
            compute_html_auto_close_tag("<div/", 5, "html", "index.html"),
            None
        );

        // Quoted '>' inside attribute does not trigger.
        assert_eq!(
            compute_html_auto_close_tag("<div title=\"a", 13, "html", "index.html"),
            None
        );

        // JSX/TSX: component tags auto-close, but TypeScript generics do not.
        let jsx_edit = compute_html_auto_close_tag("return <Button", 14, "typescript", "App.tsx")
            .expect("auto-close JSX");
        assert_eq!(jsx_edit.replacement, "></Button>");
        assert_eq!(
            compute_html_auto_close_tag("const x: Vec<String", 19, "typescript", "App.tsx"),
            None
        );
    }

    #[test]
    fn html_enter_between_tags_splits_and_indents() {
        let src = "    <div></div>";
        let cursor = "    <div>".len();
        let edit = compute_html_enter_between_tags(src, cursor, "html", "index.html", 2, true)
            .expect("split html tags");
        let mut out = src.to_string();
        out.replace_range(edit.byte_range, &edit.replacement);
        assert_eq!(out, "    <div>\n      \n    </div>");
        assert_eq!(edit.new_selection, 16..16);
    }

    #[test]
    fn detect_indentation_infers_two_four_eight_spaces_and_tabs() {
        let two_spaces = "fn a() {\n  let x = 1;\n  if x > 0 {\n    x\n  }\n}\n";
        assert_eq!(
            detect_indentation(two_spaces, 4),
            Some(DetectedIndentation {
                insert_spaces: true,
                tab_size: 2,
            })
        );

        let four_spaces = "fn a() {\n    let x = 1;\n    if x > 0 {\n        x\n    }\n}\n";
        assert_eq!(
            detect_indentation(four_spaces, 2),
            Some(DetectedIndentation {
                insert_spaces: true,
                tab_size: 4,
            })
        );

        let eight_spaces =
            "fn a() {\n        let x = 1;\n        if x > 0 {\n                x\n        }\n}\n";
        assert_eq!(
            detect_indentation(eight_spaces, 4),
            Some(DetectedIndentation {
                insert_spaces: true,
                tab_size: 8,
            })
        );

        let tabs = "int main() {\n\treturn 0;\n}\n";
        assert_eq!(
            detect_indentation(tabs, 4),
            Some(DetectedIndentation {
                insert_spaces: false,
                tab_size: 4,
            })
        );

        assert_eq!(detect_indentation("plain\nno indent\n", 4), None);
    }

    #[test]
    fn convert_indentation_converts_between_spaces_and_tabs() {
        let spaces_4 = "fn a() {\n    let x = 1;\n        let y = 2;\n}\n";
        assert_eq!(
            convert_indentation(spaces_4, 4, false, 4).as_deref(),
            Some("fn a() {\n\tlet x = 1;\n\t\tlet y = 2;\n}\n")
        );
        assert_eq!(
            convert_indentation(spaces_4, 4, true, 2).as_deref(),
            Some("fn a() {\n  let x = 1;\n    let y = 2;\n}\n")
        );

        let tabs = "fn a() {\r\n\tlet x = 1;\r\n\t\tlet y = 2;\r\n}\r\n";
        assert_eq!(
            convert_indentation(tabs, 4, true, 2).as_deref(),
            Some("fn a() {\r\n  let x = 1;\r\n    let y = 2;\r\n}\r\n")
        );
        assert_eq!(convert_indentation(spaces_4, 4, true, 4), None);
    }

    #[test]
    fn convert_line_endings_switches_lf_and_crlf() {
        assert_eq!(
            convert_line_endings("a\nb\nc\n", LineEnding::Crlf).as_deref(),
            Some("a\r\nb\r\nc\r\n")
        );
        assert_eq!(
            convert_line_endings("a\r\nb\r\nc\r\n", LineEnding::Lf).as_deref(),
            Some("a\nb\nc\n")
        );
        assert_eq!(convert_line_endings("a\nb\n", LineEnding::Lf), None);
        assert_eq!(convert_line_endings("a\r\nb\r\n", LineEnding::Crlf), None);
    }

    #[test]
    fn trim_trailing_whitespace_and_insert_final_newline() {
        assert_eq!(
            trim_trailing_whitespace("a  \nb\t\r\nc\n").as_deref(),
            Some("a\nb\r\nc\n")
        );
        assert_eq!(trim_trailing_whitespace("a\nb\n"), None);

        assert_eq!(
            insert_final_newline("hello", LineEnding::Lf).as_deref(),
            Some("hello\n")
        );
        assert_eq!(
            insert_final_newline("a\r\nb", LineEnding::Crlf).as_deref(),
            Some("a\r\nb\r\n")
        );
        assert_eq!(insert_final_newline("hello\n", LineEnding::Lf), None);
        assert_eq!(insert_final_newline("", LineEnding::Lf), None);

        assert_eq!(
            apply_save_hygiene("hello   \r\nworld\t", true, true, LineEnding::Crlf).as_deref(),
            Some("hello\r\nworld\r\n")
        );
        assert_eq!(
            apply_save_hygiene("hello\n", true, true, LineEnding::Lf),
            None
        );
    }
}
