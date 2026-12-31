//! What a Markdown formatting command does to a text and its selection. Pure: the editor widget
//! applies the result to its text field.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownFormat {
    Heading,
    Bold,
    Italic,
    Quote,
    Code,
    Link,
    Bullets,
    Numbers,
    Tasks,
}

/// One replacement in the text, and what is selected after it. Offsets are UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatEdit {
    /// The part of the old text to replace.
    pub range: Range<usize>,
    pub text: String,
    /// The selection in the new text.
    pub selection: Range<usize>,
}

/// Turns `format` on or off for `selection`, the way a word processor does.
///
/// - With a selection, that text is formatted and stays selected.
/// - With the caret inside a word, the word is formatted.
/// - With the caret anywhere else, the format starts there: what is typed next has it. The same
///   command again ends it.
/// - Headings, quotes and lists apply to every line the selection touches.
pub fn toggle_format(value: &str, selection: Range<usize>, format: MarkdownFormat) -> FormatEdit {
    let mut selection = selection;
    // A selection that ends at the start of a line does not touch that line.
    if !selection.is_empty() && value[selection.clone()].ends_with('\n') {
        selection.end -= 1;
    }
    match format {
        MarkdownFormat::Bold => toggle_inline(value, selection, Inline::Bold),
        MarkdownFormat::Italic => toggle_inline(value, selection, Inline::Italic),
        MarkdownFormat::Code if value[selection.clone()].contains('\n') => {
            toggle_code_block(value, selection)
        }
        MarkdownFormat::Code => toggle_inline(value, selection, Inline::Code),
        MarkdownFormat::Link => insert_link(value, selection),
        MarkdownFormat::Quote => toggle_quote(value, selection),
        MarkdownFormat::Heading => toggle_marker(value, selection, Marker::Heading),
        MarkdownFormat::Bullets => toggle_marker(value, selection, Marker::Bullet),
        MarkdownFormat::Numbers => toggle_marker(value, selection, Marker::Number),
        MarkdownFormat::Tasks => toggle_marker(value, selection, Marker::Task),
    }
}

/// Which side of the selected text an edit is on, for an edit exactly at its edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Before,
    After,
}

#[derive(Debug, Clone)]
struct Edit {
    range: Range<usize>,
    text: String,
    side: Side,
}

impl Edit {
    fn insert(at: usize, text: impl Into<String>, side: Side) -> Self {
        Self {
            range: at..at,
            text: text.into(),
            side,
        }
    }

    fn delete(range: Range<usize>, side: Side) -> Self {
        Self {
            range,
            text: String::new(),
            side,
        }
    }
}

/// Joins `edits` into one replacement and moves `selection` along with the text around it.
fn finish(value: &str, mut edits: Vec<Edit>, selection: Range<usize>) -> FormatEdit {
    edits.sort_by_key(|edit| edit.range.start);
    let moved = |offset: usize| {
        let (mut added, mut removed) = (0, 0);
        for edit in &edits {
            let counts = edit.range.start < offset
                || (edit.range.start == offset && edit.side == Side::Before);
            if !counts {
                continue;
            }
            added += edit.text.len();
            if edit.range.end > offset {
                return edit.range.start + added - removed;
            }
            removed += edit.range.len();
        }
        offset + added - removed
    };
    let start = moved(selection.start);
    let selection = start..moved(selection.end).max(start);

    let (Some(first), Some(last)) = (
        edits.first().map(|edit| edit.range.start),
        edits.iter().map(|edit| edit.range.end).max(),
    ) else {
        return FormatEdit {
            range: selection.start..selection.start,
            text: String::new(),
            selection,
        };
    };
    let mut text = String::new();
    let mut at = first;
    for edit in &edits {
        text.push_str(&value[at..edit.range.start]);
        text.push_str(&edit.text);
        at = edit.range.end;
    }
    FormatEdit {
        range: first..last,
        text,
        selection,
    }
}

fn line_start(value: &str, offset: usize) -> usize {
    value[..offset].rfind('\n').map_or(0, |at| at + 1)
}

fn line_end(value: &str, offset: usize) -> usize {
    value[offset..]
        .find('\n')
        .map_or(value.len(), |at| offset + at)
}

/// The range of every line `selection` touches, without the line breaks.
fn lines(value: &str, selection: &Range<usize>) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = line_start(value, selection.start);
    loop {
        let end = line_end(value, start);
        lines.push(start..end);
        if end >= selection.end {
            return lines;
        }
        start = end + 1;
    }
}

/// `range` without the white space at its ends.
fn trimmed(value: &str, range: Range<usize>) -> Range<usize> {
    let text = &value[range.clone()];
    let start = range.start + (text.len() - text.trim_start().len());
    start..start + text.trim().len()
}

/// The word with the caret strictly inside it.
fn word_around(value: &str, caret: usize) -> Option<Range<usize>> {
    let in_word = |c: &char| c.is_alphanumeric() || *c == '_';
    let before: usize = value[..caret]
        .chars()
        .rev()
        .take_while(in_word)
        .map(char::len_utf8)
        .sum();
    let after: usize = value[caret..]
        .chars()
        .take_while(in_word)
        .map(char::len_utf8)
        .sum();
    (before > 0 && after > 0).then(|| caret - before..caret + after)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inline {
    Bold,
    Italic,
    Code,
}

impl Inline {
    fn delimiter(self) -> &'static str {
        match self {
            Self::Bold => "**",
            Self::Italic => "*",
            Self::Code => "`",
        }
    }

    /// Whether `text` holds nothing this format could apply to.
    fn is_blank(self, text: &str) -> bool {
        text.chars()
            .all(|c| c.is_whitespace() || (c == '*' && self != Self::Code))
    }
}

/// A formatted part of the text: its two delimiters, around what they format.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    open: Range<usize>,
    close: Range<usize>,
}

impl Span {
    fn encloses(&self, range: &Range<usize>) -> bool {
        self.open.end <= range.start && range.end <= self.close.start
    }

    fn is_within(&self, range: &Range<usize>) -> bool {
        range.start <= self.open.start && self.close.end <= range.end
    }
}

/// A run of the same delimiter character.
#[derive(Debug, Clone)]
struct Run {
    range: Range<usize>,
    can_open: bool,
    can_close: bool,
}

/// Every span of `style` in one line of `value`.
///
/// A delimiter that touches the selection counts even where Markdown would not accept it yet, so
/// a format that was just started (`**|**`) or ends in a space (`**bold |**`) is still found.
fn spans(value: &str, line: &Range<usize>, selection: &Range<usize>, style: Inline) -> Vec<Span> {
    let bytes = value.as_bytes();
    let run_end = |from: usize, byte: u8| {
        let mut end = from;
        while end < line.end
            && bytes[end] == byte
            && (end == from || (end != selection.start && end != selection.end))
        {
            end += 1;
        }
        end
    };

    let mut code = Vec::new();
    let mut stars = Vec::new();
    let mut at = line.start;
    while at < line.end {
        match bytes[at] {
            b'\\' => at += 2,
            b'`' => {
                let open = at..run_end(at, b'`');
                let mut next = open.end;
                let mut close = None;
                while next < line.end {
                    if bytes[next] == b'`' {
                        let run = next..run_end(next, b'`');
                        next = run.end;
                        if run.len() == open.len() {
                            close = Some(run);
                            break;
                        }
                    } else {
                        next += 1;
                    }
                }
                at = open.end;
                if let Some(close) = close {
                    at = close.end;
                    code.push(Span { open, close });
                }
            }
            b'*' => {
                let range = at..run_end(at, b'*');
                at = range.end;
                let before = value[line.start..range.start].chars().next_back();
                let after = value[range.end..line.end].chars().next();
                stars.push(Run {
                    can_open: after.is_some_and(|c| !c.is_whitespace())
                        || range.end == selection.start,
                    can_close: before.is_some_and(|c| !c.is_whitespace())
                        || range.start == selection.end,
                    range,
                });
            }
            _ => at += 1,
        }
    }
    if style == Inline::Code {
        return code;
    }

    let mut found = Vec::new();
    let mut openers: Vec<Range<usize>> = Vec::new();
    for run in stars {
        let mut rest = run.range;
        while run.can_close
            && !rest.is_empty()
            && let Some(opener) = openers.last_mut()
        {
            let len = if rest.len() >= 2 && opener.len() >= 2 {
                2
            } else {
                1
            };
            let span = Span {
                open: opener.end - len..opener.end,
                close: rest.start..rest.start + len,
            };
            opener.end -= len;
            rest.start += len;
            if opener.start == opener.end {
                openers.pop();
            }
            if (len == 2) == (style == Inline::Bold) {
                found.push(span);
            }
        }
        if run.can_open && !rest.is_empty() {
            openers.push(rest);
        }
    }
    found
}

/// `part` without a delimiter at one end whose pair is right outside the other end, which is what
/// a selection over several lines holds of its first and last formatted parts.
fn without_edge_delimiter(
    value: &str,
    line: &Range<usize>,
    part: Range<usize>,
    style: Inline,
) -> Range<usize> {
    for span in spans(value, line, &part, style) {
        if span.open.end <= part.start
            && part.start < span.close.start
            && span.close.end <= part.end
            && style.is_blank(&value[span.close.end..part.end])
        {
            return part.start..span.close.start;
        }
        if span.close.start >= part.end
            && span.open.end < part.end
            && part.start <= span.open.start
            && style.is_blank(&value[part.start..span.open.start])
        {
            return span.open.end..part.end;
        }
    }
    part
}

fn toggle_inline(value: &str, selection: Range<usize>, style: Inline) -> FormatEdit {
    if selection.is_empty() {
        return toggle_inline_at_caret(value, selection.start, style);
    }
    // Emphasis cannot cross a list item or a paragraph, so each line is formatted by itself.
    let parts: Vec<(Range<usize>, Range<usize>)> = lines(value, &selection)
        .into_iter()
        .filter_map(|line| {
            let content = line.start + LinePrefix::parse(&value[line.clone()]).marker.end;
            let start = selection.start.max(content);
            let end = selection.end.min(line.end).max(start);
            let part = trimmed(value, start..end);
            let part = without_edge_delimiter(value, &line, part, style);
            (!part.is_empty()).then_some((line, part))
        })
        .collect();
    let (Some((_, first)), Some((_, last))) = (parts.first(), parts.last()) else {
        return finish(value, Vec::new(), selection);
    };
    let kept = first.start..last.end;

    let active: Vec<Option<Vec<Edit>>> = parts
        .iter()
        .map(|(line, part)| remove_inline(value, line, part, style))
        .collect();
    let all_active = active.iter().all(Option::is_some);
    let mut edits = Vec::new();
    for ((line, part), removal) in parts.iter().zip(active) {
        match removal {
            Some(removal) if all_active => edits.extend(removal),
            Some(_) => {}
            None => edits.extend(add_inline(value, line, part, style)),
        }
    }
    finish(value, edits, kept)
}

fn toggle_inline_at_caret(value: &str, caret: usize, style: Inline) -> FormatEdit {
    let line = line_start(value, caret)..line_end(value, caret);
    let content = line.start + LinePrefix::parse(&value[line.clone()]).marker.end;
    let caret = caret.max(content);
    let here = caret..caret;

    if let Some(word) = word_around(value, caret) {
        let edits = remove_inline(value, &line, &word, style)
            .unwrap_or_else(|| add_inline(value, &line, &word, style));
        return finish(value, edits, here);
    }
    if let Some(edits) = remove_inline(value, &line, &here, style) {
        return finish(value, edits, here);
    }
    // Right outside a formatted part, step back into it instead of opening a second one.
    for span in spans(value, &line, &here, style) {
        if span.close.end == caret {
            return finish(value, Vec::new(), span.close.start..span.close.start);
        }
        if span.open.start == caret {
            return finish(value, Vec::new(), span.open.end..span.open.end);
        }
    }
    let edits = vec![
        Edit::insert(caret, style.delimiter(), Side::Before),
        Edit::insert(caret, style.delimiter(), Side::After),
    ];
    finish(value, edits, here)
}

/// The edits that take `style` off `part`, or `None` when it does not have it. The rest of a
/// longer formatted part keeps it.
fn remove_inline(
    value: &str,
    line: &Range<usize>,
    part: &Range<usize>,
    style: Inline,
) -> Option<Vec<Edit>> {
    let spans = spans(value, line, part, style);
    if !part.is_empty()
        && let Some(span) = spans.iter().find(|span| {
            span.is_within(part)
                && style.is_blank(&value[part.start..span.open.start])
                && style.is_blank(&value[span.close.end..part.end])
        })
    {
        return Some(vec![
            Edit::delete(span.open.clone(), Side::Before),
            Edit::delete(span.close.clone(), Side::After),
        ]);
    }

    let span = spans
        .iter()
        .filter(|span| span.encloses(part))
        .min_by_key(|span| span.close.start - span.open.end)?;
    let left = &value[span.open.end..part.start];
    let right = &value[part.end..span.close.start];
    let delimiter = &value[span.open.clone()];
    // Markdown wants no space inside a delimiter, so the spaces go outside.
    Some(vec![
        if style.is_blank(left) {
            Edit::delete(span.open.clone(), Side::Before)
        } else {
            let end = span.open.end + left.trim_end().len();
            Edit::insert(end, delimiter, Side::Before)
        },
        if style.is_blank(right) {
            Edit::delete(span.close.clone(), Side::After)
        } else {
            let start = span.close.start - right.trim_start().len();
            Edit::insert(start, delimiter, Side::After)
        },
    ])
}

/// The edits that give `style` to all of `part`, joining the parts that already have it.
fn add_inline(value: &str, line: &Range<usize>, part: &Range<usize>, style: Inline) -> Vec<Edit> {
    let mut open = Some(Edit::insert(part.start, style.delimiter(), Side::Before));
    let mut close = Some(Edit::insert(part.end, style.delimiter(), Side::After));
    let mut joined = Vec::new();
    for span in spans(value, line, part, style) {
        if span.is_within(part) {
            joined.push(Edit::delete(span.open, Side::Before));
            joined.push(Edit::delete(span.close, Side::After));
        } else if span.open.start < part.start && span.close.end >= part.start {
            open = None;
            joined.push(Edit::delete(span.close, Side::Before));
        } else if span.open.start <= part.end && span.close.end > part.end {
            close = None;
            joined.push(Edit::delete(span.open, Side::After));
        }
    }
    open.into_iter().chain(joined).chain(close).collect()
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

/// Puts the selected lines in a fenced code block, or takes them out of theirs.
fn toggle_code_block(value: &str, selection: Range<usize>) -> FormatEdit {
    let lines = lines(value, &selection);
    let (Some(first), Some(last)) = (lines.first().cloned(), lines.last().cloned()) else {
        return finish(value, Vec::new(), selection);
    };

    if lines.len() > 2 && is_fence(&value[first.clone()]) && is_fence(&value[last.clone()]) {
        let edits = vec![
            Edit::delete(first.start..first.end + 1, Side::Before),
            Edit::delete(last.start - 1..last.end, Side::After),
        ];
        return finish(value, edits, selection);
    }
    let fences_above = value[..first.start].lines().filter(|l| is_fence(l)).count();
    if fences_above % 2 == 1 && last.end < value.len() {
        let above = line_start(value, first.start - 1)..first.start;
        let below = last.end..line_end(value, last.end + 1);
        if is_fence(&value[above.clone()]) && is_fence(&value[below.start + 1..below.end]) {
            let edits = vec![
                Edit::delete(above, Side::Before),
                Edit::delete(below, Side::After),
            ];
            return finish(value, edits, selection);
        }
    }

    let longest = value[first.start..last.end]
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.saturating_add(1).max(3));
    let edits = vec![
        Edit::insert(first.start, format!("{fence}\n"), Side::Before),
        Edit::insert(last.end, format!("\n{fence}"), Side::After),
    ];
    finish(value, edits, selection)
}

/// Makes the selected text a link and selects the part that is still to be written.
fn insert_link(value: &str, selection: Range<usize>) -> FormatEdit {
    const URL: &str = "url";
    let part = if selection.is_empty() {
        word_around(value, selection.start).unwrap_or(selection)
    } else {
        trimmed(value, selection)
    };
    let text = &value[part.clone()];
    let is_url = (text.starts_with("https://") || text.starts_with("http://"))
        && !text.contains(char::is_whitespace);
    let (new, selection) = if text.is_empty() {
        let label = part.start + 1;
        (format!("[]({URL})"), label..label)
    } else if is_url {
        let label = part.start + 1;
        (format!("[]({text})"), label..label)
    } else {
        let url = part.end + "[](".len();
        (format!("[{text}]({URL})"), url..url + URL.len())
    };
    FormatEdit {
        range: part,
        text: new,
        selection,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    Heading,
    Bullet,
    Number,
    Task,
}

/// What stands before the content of a line: quote marks, then a heading or list marker.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LinePrefix {
    /// The first quote mark and the space after it.
    quote: Option<Range<usize>>,
    /// The marker, empty where one would go when the line has none.
    marker: Range<usize>,
    kind: Option<Marker>,
}

impl LinePrefix {
    fn parse(line: &str) -> Self {
        let spaces = |from: usize| {
            line[from..]
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count()
        };
        let mut quote = None;
        let mut start = 0;
        while line[start + spaces(start)..].starts_with('>') {
            let mark = start + spaces(start);
            start = mark + 1;
            if line[start..].starts_with(' ') {
                start += 1;
            }
            quote.get_or_insert(mark..start);
        }
        start += spaces(start);

        let rest = &line[start..];
        let hashes = rest.bytes().take_while(|b| *b == b'#').count();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (kind, len) = if (1..=6).contains(&hashes) && rest[hashes..].starts_with(' ') {
            (Some(Marker::Heading), hashes + 1)
        } else if ["- ", "* ", "+ "].iter().any(|m| rest.starts_with(m)) {
            if ["[ ] ", "[x] ", "[X] "]
                .iter()
                .any(|m| rest[2..].starts_with(m))
            {
                (Some(Marker::Task), 6)
            } else {
                (Some(Marker::Bullet), 2)
            }
        } else if (1..=9).contains(&digits)
            && [". ", ") "].iter().any(|m| rest[digits..].starts_with(m))
        {
            (Some(Marker::Number), digits + 2)
        } else {
            (None, 0)
        };
        Self {
            quote,
            marker: start..start + len,
            kind,
        }
    }
}

/// The lines a block format applies to: blank lines between others are left alone.
fn block_lines(value: &str, selection: &Range<usize>) -> Vec<Range<usize>> {
    let all = lines(value, selection);
    let written: Vec<Range<usize>> = all
        .iter()
        .filter(|line| !value[(*line).clone()].trim().is_empty())
        .cloned()
        .collect();
    if written.is_empty() { all } else { written }
}

fn toggle_marker(value: &str, selection: Range<usize>, marker: Marker) -> FormatEdit {
    let lines: Vec<(usize, LinePrefix)> = block_lines(value, &selection)
        .into_iter()
        .map(|line| (line.start, LinePrefix::parse(&value[line])))
        .collect();
    let remove = lines.iter().all(|(_, prefix)| prefix.kind == Some(marker));
    let edits = lines
        .into_iter()
        .enumerate()
        .filter(|(_, (_, prefix))| {
            // A line that is already right keeps its marker, and a ticked task its tick.
            remove || marker == Marker::Number || prefix.kind != Some(marker)
        })
        .map(|(index, (start, prefix))| Edit {
            range: start + prefix.marker.start..start + prefix.marker.end,
            text: match marker {
                _ if remove => String::new(),
                Marker::Heading => "### ".to_string(),
                Marker::Bullet => "- ".to_string(),
                Marker::Number => format!("{}. ", index + 1),
                Marker::Task => "- [ ] ".to_string(),
            },
            side: Side::Before,
        })
        .collect();
    finish(value, edits, selection)
}

fn toggle_quote(value: &str, selection: Range<usize>) -> FormatEdit {
    let quote = |line: &Range<usize>| LinePrefix::parse(&value[line.clone()]).quote;
    let remove = block_lines(value, &selection)
        .iter()
        .all(|line| quote(line).is_some());
    let all = lines(value, &selection);
    let single = all.len() == 1;
    let edits = all
        .into_iter()
        .filter_map(|line| match quote(&line) {
            Some(mark) if remove => Some(Edit::delete(
                line.start + mark.start..line.start + mark.end,
                Side::Before,
            )),
            None if !remove => {
                // A blank line needs the mark too, or it would split the quote in two.
                let mark = if line.is_empty() && !single {
                    ">"
                } else {
                    "> "
                };
                Some(Edit::insert(line.start, mark, Side::Before))
            }
            _ => None,
        })
        .collect();
    finish(value, edits, selection)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies `format` to a text with its selection drawn in it: `|` for a caret, or `«` and
    /// `»` around the selected text.
    fn toggled(marked: &str, format: MarkdownFormat) -> String {
        let (value, selection) = if let Some(caret) = marked.find('|') {
            (marked.replace('|', ""), caret..caret)
        } else {
            let start = marked.find('«').unwrap();
            let end = marked.find('»').unwrap() - '«'.len_utf8();
            (marked.replace(['«', '»'], ""), start..end)
        };
        let edit = toggle_format(&value, selection, format);
        let mut next = value;
        next.replace_range(edit.range, &edit.text);
        if edit.selection.is_empty() {
            next.insert(edit.selection.start, '|');
        } else {
            next.insert(edit.selection.end, '»');
            next.insert(edit.selection.start, '«');
        }
        next
    }

    #[track_caller]
    fn check(format: MarkdownFormat, cases: &[(&str, &str)]) {
        for (before, after) in cases {
            assert_eq!(toggled(before, format), *after, "{format:?} on {before:?}");
        }
    }

    #[test]
    fn a_caret_starts_a_format_and_the_same_command_ends_it() {
        check(
            MarkdownFormat::Bold,
            &[
                ("|", "**|**"),
                ("**|**", "|"),
                ("hello |", "hello **|**"),
                ("hello|", "hello**|**"),
                ("**hello|**", "**hello**|"),
                ("**hello**|", "**hello|**"),
                ("|**hello**", "**|hello**"),
                // The space typed before ending bold would break it, so it moves out.
                ("**hello |**", "**hello** |"),
                ("**one | two**", "**one** | **two**"),
                ("- |", "- **|**"),
                ("|- item", "- **|**item"),
            ],
        );
        check(
            MarkdownFormat::Italic,
            &[("|", "*|*"), ("*|*", "|"), ("*hello |*", "*hello* |")],
        );
        check(
            MarkdownFormat::Code,
            &[("|", "`|`"), ("`|`", "|"), ("`let x|`", "`let x`|")],
        );
    }

    #[test]
    fn a_selection_is_formatted_and_stays_selected() {
        check(
            MarkdownFormat::Bold,
            &[
                ("say «hello» now", "say **«hello»** now"),
                ("say **«hello»** now", "say «hello» now"),
                ("say «**hello**» now", "say «hello» now"),
                ("say« hello »now", "say **«hello»** now"),
                ("«perché è così»", "**«perché è così»**"),
                ("2 * 3 «four»", "2 * 3 **«four»**"),
            ],
        );
        check(MarkdownFormat::Code, &[("«a * b»", "`«a * b»`")]);
        check(MarkdownFormat::Bold, &[("«   »", "«   »")]);
    }

    #[test]
    fn a_caret_inside_a_word_formats_the_word() {
        check(
            MarkdownFormat::Bold,
            &[
                ("say hel|lo now", "say **hel|lo** now"),
                ("say **hel|lo** now", "say hel|lo now"),
            ],
        );
    }

    #[test]
    fn bold_and_italic_combine_and_come_off_separately() {
        check(
            MarkdownFormat::Italic,
            &[
                ("**|**", "***|***"),
                ("***|***", "**|**"),
                ("**«hello»**", "***«hello»***"),
                ("***«hello»***", "**«hello»**"),
                ("«***hello***»", "«**hello**»"),
            ],
        );
        check(
            MarkdownFormat::Bold,
            &[
                ("*«hello»*", "***«hello»***"),
                ("***«hello»***", "*«hello»*"),
                ("***hello|***", "***hello**|*"),
            ],
        );
    }

    #[test]
    fn part_of_a_formatted_text_joins_or_leaves_it() {
        check(
            MarkdownFormat::Bold,
            &[
                ("**one «two» three**", "**one** «two» **three**"),
                ("**«one» two**", "«one» **two**"),
                ("«one **two** three»", "**«one two three»**"),
                ("**one «two** three»", "**one «two three»**"),
                ("«one **two» three**", "**«one two» three**"),
            ],
        );
    }

    #[test]
    fn several_lines_are_formatted_one_by_one() {
        check(
            MarkdownFormat::Bold,
            &[
                ("«- one\n\n- two»", "- **«one**\n\n- **two»**"),
                ("- **«one**\n\n- **two»**", "- «one\n\n- two»"),
                ("«**one**\ntwo»", "«**one**\n**two»**"),
                ("«one\n»two", "**«one»**\ntwo"),
            ],
        );
    }

    #[test]
    fn code_on_several_lines_is_a_block() {
        check(
            MarkdownFormat::Code,
            &[
                ("a\n«b\nc»\nd", "a\n```\n«b\nc»\n```\nd"),
                ("a\n```\n«b\nc»\n```\nd", "a\n«b\nc»\nd"),
                ("«```\nb\nc\n```»", "«b\nc»"),
                // Between two blocks is not inside one.
                (
                    "```\n```\n«b\nc»\n```\n```",
                    "```\n```\n```\n«b\nc»\n```\n```\n```",
                ),
                ("«```\nb»", "````\n«```\nb»\n````"),
            ],
        );
    }

    #[test]
    fn a_link_selects_what_is_still_to_be_written() {
        check(
            MarkdownFormat::Link,
            &[
                ("|", "[|](url)"),
                ("see «docs» now", "see [docs](«url») now"),
                ("see do|cs now", "see [docs](«url») now"),
                ("«https://example.com»", "[|](https://example.com)"),
            ],
        );
    }

    #[test]
    fn block_formats_toggle_on_every_line() {
        check(
            MarkdownFormat::Heading,
            &[
                ("|", "### |"),
                ("one\ntw|o", "one\n### tw|o"),
                ("### tw|o", "tw|o"),
                ("# tw|o", "tw|o"),
                ("> |", "> ### |"),
            ],
        );
        check(
            MarkdownFormat::Bullets,
            &[
                ("one|", "- one|"),
                ("- one|", "one|"),
                ("«one\n\ntwo»", "- «one\n\n- two»"),
                ("«1. one\n2. two»", "- «one\n- two»"),
                ("«* one\ntwo»", "«* one\n- two»"),
            ],
        );
        check(
            MarkdownFormat::Numbers,
            &[
                ("«one\n  two\nthree»", "1. «one\n  2. two\n3. three»"),
                ("«1. one\n2. two»", "«one\ntwo»"),
            ],
        );
        check(
            MarkdownFormat::Tasks,
            &[
                ("- one|", "- [ ] one|"),
                ("- [x] one|", "one|"),
                ("- [x] «one\ntwo»", "- [x] «one\n- [ ] two»"),
            ],
        );
        check(
            MarkdownFormat::Quote,
            &[
                ("|", "> |"),
                ("«one\n\ntwo»", "> «one\n>\n> two»"),
                ("> «one\n>\n> two»", "«one\n\ntwo»"),
                (">> one|", "> one|"),
            ],
        );
    }
}
