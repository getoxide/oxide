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
    // A selection that ends at the start of a line does not touch that line, nor blank ones above.
    while !selection.is_empty() && value[selection.clone()].ends_with('\n') {
        selection.end -= 1;
    }
    match format {
        MarkdownFormat::Bold => toggle_inline(value, selection, Inline::Bold),
        MarkdownFormat::Italic => toggle_inline(value, selection, Inline::Italic),
        MarkdownFormat::Code
            if value[selection.clone()].contains('\n')
                || (!selection.is_empty() && fences_around(value, &selection).is_some()) =>
        {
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
    // What is inserted at a place comes before what is deleted from there.
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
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

/// `range` without the white space at its ends, nor the quote mark or list marker of a line it only
/// touches there: a delimiter next to those would not be read as one.
fn trimmed(value: &str, range: Range<usize>) -> Range<usize> {
    let Range { mut start, mut end } = range;
    loop {
        let text = &value[start..end];
        start += text.len() - text.trim_start().len();
        end = start + text.trim().len();
        if start == end {
            return start..end;
        }
        let first = line_start(value, start);
        let content = first
            + LinePrefix::parse(&value[first..line_end(value, start)])
                .marker
                .end;
        if start < content {
            start = content.min(end);
            continue;
        }
        let last = line_start(value, end);
        let content = last
            + LinePrefix::parse(&value[last..line_end(value, end)])
                .marker
                .end;
        if last > start && end <= content {
            end = last - 1;
            continue;
        }
        return start..end;
    }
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
            .all(|c| c.is_whitespace() || (matches!(c, '*' | '_') && self != Self::Code))
    }

    /// Whether a run of `len` emphasis characters holds this format: two are bold, one is italic
    /// and three are both.
    fn is_in_run(self, len: usize) -> bool {
        match self {
            Self::Bold => len >= 2,
            Self::Italic => len % 2 == 1,
            Self::Code => false,
        }
    }
}

/// Whether the line `below` goes on with the paragraph, list item or quote of the line `above`.
fn continues(above: &str, below: &str) -> bool {
    let (first, second) = (LinePrefix::parse(above), LinePrefix::parse(below));
    let is_written = |line: &str, prefix: &LinePrefix| !line[prefix.marker.end..].trim().is_empty();
    is_written(above, &first)
        && is_written(below, &second)
        && first.kind != Some(Marker::Heading)
        && second.kind.is_none()
        && first.depth == second.depth
        && !is_fence(above)
        && !is_fence(below)
}

/// The paragraph, list item or heading around `offset`: how far a delimiter can reach its pair.
fn block_around(value: &str, offset: usize) -> Range<usize> {
    let mut first = line_start(value, offset)..line_end(value, offset);
    let mut last = first.clone();
    while first.start > 0 {
        let above = line_start(value, first.start - 1)..first.start - 1;
        if !continues(&value[above.clone()], &value[first.clone()]) {
            break;
        }
        first = above;
    }
    while last.end < value.len() {
        let below = last.end + 1..line_end(value, last.end + 1);
        if !continues(&value[last.clone()], &value[below.clone()]) {
            break;
        }
        last = below;
    }
    first.start..last.end
}

/// Where the content of a line or block starts, after a list marker or quote mark.
fn content_start(value: &str, range: &Range<usize>) -> usize {
    range.start + LinePrefix::parse(&value[range.clone()]).marker.end
}

/// A formatted part of the text: its two delimiters, around what they format.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    open: Range<usize>,
    close: Range<usize>,
}

impl Span {
    /// The span with its delimiters.
    fn whole(&self) -> Range<usize> {
        self.open.start..self.close.end
    }

    fn encloses(&self, range: &Range<usize>) -> bool {
        self.open.end <= range.start && range.end <= self.close.start
    }

    fn is_within(&self, range: &Range<usize>) -> bool {
        range.start <= self.open.start && self.close.end <= range.end
    }

    fn overlaps(&self, range: &Range<usize>) -> bool {
        self.open.start < range.end && range.start < self.close.end
    }
}

/// A run of the same delimiter character.
#[derive(Debug, Clone)]
struct Run {
    range: Range<usize>,
    can_open: bool,
    can_close: bool,
}

/// Every span of `style` in one block of `value`.
fn spans(value: &str, block: &Range<usize>, selection: &Range<usize>, style: Inline) -> Vec<Span> {
    scan(value, block, selection, style).0
}

/// Every span of `style` in one block of `value`, and the emphasis runs left without a pair.
///
/// A delimiter that touches the selection counts even where Markdown would not accept it yet, so
/// a format that was just started (`**|**`) or ends in a space (`**bold |**`) is still found.
fn scan(
    value: &str,
    block: &Range<usize>,
    selection: &Range<usize>,
    style: Inline,
) -> (Vec<Span>, Vec<Range<usize>>) {
    let bytes = value.as_bytes();
    let run_end = |from: usize, byte: u8| {
        let mut end = from;
        while end < block.end
            && bytes[end] == byte
            && (end == from || (end != selection.start && end != selection.end))
        {
            end += 1;
        }
        end
    };

    let mut code = Vec::new();
    let (mut stars, mut underscores) = (Vec::new(), Vec::new());
    let mut at = block.start;
    while at < block.end {
        match bytes[at] {
            b'\\' => at += 2,
            b'`' => {
                let open = at..run_end(at, b'`');
                let mut next = open.end;
                let mut close = None;
                while next < block.end {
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
            byte @ (b'*' | b'_') => {
                let range = at..run_end(at, byte);
                at = range.end;
                let before = value[block.start..range.start].chars().next_back();
                let after = value[range.end..block.end].chars().next();
                let is_written = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
                // An underscore inside a word is only one of its characters.
                let is_word =
                    |c: Option<char>| byte == b'_' && c.is_some_and(char::is_alphanumeric);
                let run = Run {
                    can_open: (is_written(after) && !is_word(before))
                        || range.end == selection.start,
                    can_close: (is_written(before) && !is_word(after))
                        || range.start == selection.end,
                    range,
                };
                if byte == b'*' {
                    stars.push(run);
                } else {
                    underscores.push(run);
                }
            }
            _ => at += 1,
        }
    }
    if style == Inline::Code {
        return (code, Vec::new());
    }

    let (mut found, mut unpaired) = pair_runs(stars, style);
    let (more, rest) = pair_runs(underscores, style);
    found.extend(more);
    unpaired.extend(rest);
    (found, unpaired)
}

/// Pairs the runs of one emphasis character, innermost first as Markdown does.
fn pair_runs(runs: Vec<Run>, style: Inline) -> (Vec<Span>, Vec<Range<usize>>) {
    let mut found = Vec::new();
    let mut openers: Vec<Range<usize>> = Vec::new();
    for run in runs {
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
    (found, openers)
}

/// `part` without a delimiter at one end whose pair is right outside the other end, which is what
/// a selection over several blocks holds of its first and last formatted parts.
fn without_edge_delimiter(
    value: &str,
    block: &Range<usize>,
    part: Range<usize>,
    style: Inline,
) -> Range<usize> {
    for span in spans(value, block, &part, style) {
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

/// `part` with all of every code span it touches: emphasis inside code is only text.
fn around_code(
    value: &str,
    block: &Range<usize>,
    mut part: Range<usize>,
    style: Inline,
) -> Range<usize> {
    if style == Inline::Code {
        return part;
    }
    while let Some(span) = spans(value, block, &part, Inline::Code)
        .into_iter()
        .find(|span| span.overlaps(&part) && !span.is_within(&part))
    {
        part = part.start.min(span.open.start)..part.end.max(span.close.end);
    }
    part
}

/// `part` with all of every other emphasis it covers half of, since two spans cannot cross.
fn around_crossed(
    value: &str,
    block: &Range<usize>,
    mut part: Range<usize>,
    style: Inline,
) -> Range<usize> {
    let Some(other) = other_emphasis(style) else {
        return part;
    };
    while let Some(span) = spans(value, block, &part, other)
        .into_iter()
        .find(|span| span.overlaps(&part) && !span.encloses(&part) && !span.is_within(&part))
    {
        part = part.start.min(span.open.start)..part.end.max(span.close.end);
    }
    part
}

fn other_emphasis(style: Inline) -> Option<Inline> {
    match style {
        Inline::Bold => Some(Inline::Italic),
        Inline::Italic => Some(Inline::Bold),
        Inline::Code => None,
    }
}

fn toggle_inline(value: &str, selection: Range<usize>, style: Inline) -> FormatEdit {
    if selection.is_empty() {
        return toggle_inline_at_caret(value, selection.start, style);
    }
    // Emphasis cannot leave a paragraph or a list item, so each is formatted by itself.
    let mut parts: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    let mut at = selection.start;
    while at <= selection.end {
        let block = block_around(value, at);
        at = block.end + 1;
        let start = selection.start.max(content_start(value, &block));
        let end = selection.end.min(block.end).max(start);
        let part = trimmed(value, start..end);
        if !part.is_empty() {
            let part = around_code(value, &block, part, style);
            let part = without_edge_delimiter(value, &block, part, style);
            parts.push((block, part));
        }
    }

    let removals: Vec<Option<Vec<Edit>>> = parts
        .iter()
        .map(|(block, part)| remove_inline(value, block, part, style))
        .collect();
    let edits = if removals.iter().all(Option::is_some) {
        removals.into_iter().flatten().flatten().collect()
    } else {
        let mut edits = Vec::new();
        for ((block, part), removal) in parts.iter_mut().zip(removals) {
            if removal.is_none() {
                *part = around_crossed(value, block, part.clone(), style);
                edits.extend(add_inline(value, block, part, style));
            }
        }
        edits
    };
    let kept = match (parts.first(), parts.last()) {
        (Some((_, first)), Some((_, last))) => first.start..last.end,
        _ => selection,
    };
    finish(value, edits, kept)
}

fn toggle_inline_at_caret(value: &str, caret: usize, style: Inline) -> FormatEdit {
    let block = block_around(value, caret);
    // A line can only be formatted after its marker.
    let line = line_start(value, caret)..line_end(value, caret);
    let caret = caret.max(content_start(value, &line));
    let here = caret..caret;
    let jump = |to: usize| finish(value, Vec::new(), to..to);

    if let Some(word) = word_around(value, caret) {
        let word = around_code(value, &block, word, style);
        let edits = remove_inline(value, &block, &word, style).unwrap_or_else(|| {
            let word = around_crossed(value, &block, word, style);
            add_inline(value, &block, &word, style)
        });
        return finish(value, edits, here);
    }
    let spans = spans(value, &block, &here, style);
    if let Some(span) = innermost(&spans, &here) {
        // At the end of another emphasis inside this one, both can only end together.
        if style.is_blank(&value[caret..span.close.start])
            && nested_around(value, &block, span, &here, style).is_some()
        {
            return jump(span.close.end);
        }
        let edits = remove_inline(value, &block, &here, style).unwrap_or_default();
        return finish(value, edits, here);
    }
    // Right outside a formatted part, step back into it instead of opening a second one.
    for span in &spans {
        if span.close.end == caret {
            return jump(span.close.start);
        }
        if span.open.start == caret {
            return jump(span.open.end);
        }
    }
    if let Some(edit) = end_format_from_above(value, &block, caret, style) {
        return edit;
    }
    let edits = vec![
        Edit::insert(caret, style.delimiter(), Side::Before),
        Edit::insert(caret, style.delimiter(), Side::After),
    ];
    finish(value, edits, here)
}

/// Ends a format that was started in an earlier paragraph or list item, where the caret has only
/// its closing delimiter left in front. Every block in between gets its own pair.
fn end_format_from_above(
    value: &str,
    block: &Range<usize>,
    caret: usize,
    style: Inline,
) -> Option<FormatEdit> {
    let stars = |range: &Range<usize>| value[range.clone()].bytes().all(|b| b == b'*');
    let run = value[caret..block.end]
        .bytes()
        .take_while(|b| *b == b'*')
        .count();
    if !style.is_in_run(run) {
        return None;
    }
    let len = style.delimiter().len();
    let pair = |part: &Range<usize>| {
        [
            Edit::insert(part.start, style.delimiter(), Side::Before),
            Edit::insert(part.end, style.delimiter(), Side::Before),
        ]
    };

    let mut edits = vec![Edit::delete(caret..caret + len, Side::After)];
    let part = trimmed(value, content_start(value, block)..caret);
    if !part.is_empty() {
        edits.extend(pair(&part));
    }
    let mut start = block.start;
    while start > 0 {
        let above = block_around(value, start - 1);
        start = above.start;
        let end = above.end..above.end;
        let (_, unpaired) = scan(value, &above, &end, style);
        let opener = unpaired
            .into_iter()
            .rev()
            .find(|run| style.is_in_run(run.len()) && stars(run));
        if let Some(opener) = opener {
            let part = trimmed(value, opener.end..above.end);
            edits.push(if part.is_empty() {
                Edit::delete(opener.end - len..opener.end, Side::Before)
            } else {
                Edit::insert(part.end, style.delimiter(), Side::Before)
            });
            return Some(finish(value, edits, caret..caret));
        }
        let part = trimmed(
            value,
            content_start(value, &above).min(above.end)..above.end,
        );
        if !part.is_empty() {
            edits.extend(add_inline(value, &above, &part, style));
        }
    }
    None
}

fn innermost<'a>(spans: &'a [Span], part: &Range<usize>) -> Option<&'a Span> {
    spans
        .iter()
        .filter(|span| span.encloses(part))
        .min_by_key(|span| span.close.start - span.open.end)
}

/// The other emphasis around `part` inside `span`, unless the two share their whole text.
fn nested_around(
    value: &str,
    block: &Range<usize>,
    span: &Span,
    part: &Range<usize>,
    style: Inline,
) -> Option<Range<usize>> {
    spans(value, block, part, other_emphasis(style)?)
        .into_iter()
        .filter(|other| other.encloses(part) && span.encloses(&other.whole()))
        .find(|other| {
            !style.is_blank(&value[span.open.end..other.open.start])
                || !style.is_blank(&value[other.close.end..span.close.start])
        })
        .map(|other| other.whole())
}

/// The edits that take `style` off `part`, or `None` when it does not have it. The rest of a
/// longer formatted part keeps it.
fn remove_inline(
    value: &str,
    block: &Range<usize>,
    part: &Range<usize>,
    style: Inline,
) -> Option<Vec<Edit>> {
    let spans = spans(value, block, part, style);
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

    let span = innermost(&spans, part)?;
    // Splitting inside another emphasis would cross it, so all of that one is taken out.
    let part = nested_around(value, block, span, part, style).unwrap_or_else(|| part.clone());
    let left = trimmed(value, span.open.end..part.start);
    let right = trimmed(value, part.end..span.close.start);
    let delimiter = &value[span.open.clone()];
    // Markdown wants no space inside a delimiter, so the spaces go outside.
    Some(vec![
        if style.is_blank(&value[left.clone()]) {
            Edit::delete(span.open.clone(), Side::Before)
        } else {
            Edit::insert(left.end, delimiter, Side::Before)
        },
        if style.is_blank(&value[right.clone()]) {
            Edit::delete(span.close.clone(), Side::After)
        } else {
            Edit::insert(right.start, delimiter, Side::After)
        },
    ])
}

/// The edits that give `style` to all of `part`, joining the parts that already have it.
fn add_inline(value: &str, block: &Range<usize>, part: &Range<usize>, style: Inline) -> Vec<Edit> {
    let mut open = Some(Edit::insert(part.start, style.delimiter(), Side::Before));
    let mut close = Some(Edit::insert(part.end, style.delimiter(), Side::After));
    let mut joined = Vec::new();
    for span in spans(value, block, part, style) {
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

/// The fences right above and below the lines `selection` touches, each with the line break that
/// goes with it.
fn fences_around(value: &str, selection: &Range<usize>) -> Option<(Range<usize>, Range<usize>)> {
    let start = line_start(value, selection.start);
    let end = line_end(value, selection.end);
    let fences_above = value[..start].lines().filter(|l| is_fence(l)).count();
    if fences_above % 2 == 0 || end == value.len() {
        return None;
    }
    let above = line_start(value, start - 1)..start;
    let below = end..line_end(value, end + 1);
    (is_fence(&value[above.clone()]) && is_fence(&value[below.start + 1..below.end]))
        .then_some((above, below))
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
    if let Some((above, below)) = fences_around(value, &selection) {
        let edits = vec![
            Edit::delete(above, Side::Before),
            Edit::delete(below, Side::After),
        ];
        return finish(value, edits, selection);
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

/// The address of the link that `part` is in.
fn link_address(value: &str, part: &Range<usize>) -> Option<Range<usize>> {
    let line = line_start(value, part.start)..line_end(value, part.start);
    let text = &value[line.clone()];
    text.match_indices("](").find_map(|(middle, _)| {
        let start = line.start + text[..middle].rfind('[')?;
        let address = line.start + middle + 2;
        let end = address + value[address..line.end].find(')')?;
        let is_inside = if part.is_empty() {
            start < part.start && part.end <= end
        } else {
            start <= part.start && part.end <= end + 1
        };
        is_inside.then_some(address..end)
    })
}

/// Makes the selected text a link and selects the part that is still to be written. In a link,
/// selects its address.
fn insert_link(value: &str, selection: Range<usize>) -> FormatEdit {
    const URL: &str = "url";
    if let Some(address) = link_address(value, &selection) {
        return finish(value, Vec::new(), address);
    }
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
    /// How many quotes the line is in.
    depth: usize,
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
        let mut depth = 0;
        let mut start = 0;
        while line[start + spaces(start)..].starts_with('>') {
            let mark = start + spaces(start);
            start = mark + 1;
            if line[start..].starts_with(' ') {
                start += 1;
            }
            quote.get_or_insert(mark..start);
            depth += 1;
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
            depth,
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
                let is_blank = value[line.clone()].trim_end_matches('\r').is_empty();
                let mark = if is_blank && !single { ">" } else { "> " };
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
    fn each_paragraph_and_list_item_is_formatted_by_itself() {
        check(
            MarkdownFormat::Bold,
            &[
                ("«- one\n\n- two»", "- **«one**\n\n- **two»**"),
                ("- **«one**\n\n- **two»**", "- «one\n\n- two»"),
                ("«one\ntwo»", "**«one\ntwo»**"),
                ("**«one\ntwo»**", "«one\ntwo»"),
                ("«**one**\ntwo»", "**«one\ntwo»**"),
                ("> «one\n> two»", "> **«one\n> two»**"),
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
                // In a link the command goes on to its address.
                ("see [docs|](url) now", "see [docs](«url») now"),
                ("see [do|cs](url) now", "see [docs](«url») now"),
                ("«[docs](url)»", "[docs](«url»)"),
                ("[docs](url)|", "[docs](url)[|](url)"),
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

    #[test]
    fn a_format_ends_after_new_lines_were_typed_in_it() {
        check(
            MarkdownFormat::Bold,
            &[
                ("**hi\nthere|**", "**hi\nthere**|"),
                ("**hi\n\nthere|**", "**hi**\n\n**there**|"),
                ("**hi\n\nthere |**", "**hi**\n\n**there** |"),
                ("**hi\n\n|**", "**hi**\n\n|"),
                ("**\n\nhi|**", "\n\n**hi**|"),
                ("- **a\n- b\n- c|**", "- **a**\n- **b**\n- **c**|"),
            ],
        );
        check(
            MarkdownFormat::Italic,
            &[
                ("*hi\nthere|*", "*hi\nthere*|"),
                ("*hi\n\nthere|*", "*hi*\n\n*there*|"),
            ],
        );
    }

    #[test]
    fn formats_never_cross_each_other() {
        check(
            MarkdownFormat::Bold,
            &[
                ("`a «b` c»", "**«`a b` c»**"),
                ("`a b|c`", "**`a b|c`**"),
                ("**«`ab`»**", "«`ab`»"),
            ],
        );
        check(
            MarkdownFormat::Italic,
            &[
                ("**a «b** c»", "*«**a b** c»*"),
                ("*a **b|***", "*a **b***|"),
                ("***«x»** y*", "**«x»** *y*"),
            ],
        );
    }

    #[test]
    fn underscore_emphasis_is_found_and_underscores_in_words_are_not() {
        check(
            MarkdownFormat::Italic,
            &[("_«x»_", "«x»"), ("«_x_»", "«x»"), ("«a_b_c»", "*«a_b_c»*")],
        );
        check(MarkdownFormat::Bold, &[("__«x»__", "«x»")]);
    }

    #[test]
    fn every_short_text_gives_a_valid_edit() {
        let formats = [
            MarkdownFormat::Heading,
            MarkdownFormat::Bold,
            MarkdownFormat::Italic,
            MarkdownFormat::Quote,
            MarkdownFormat::Code,
            MarkdownFormat::Link,
            MarkdownFormat::Bullets,
            MarkdownFormat::Numbers,
            MarkdownFormat::Tasks,
        ];
        let mut texts = vec![String::new()];
        let mut last = texts.clone();
        for _ in 0..4 {
            last = last
                .iter()
                .flat_map(|text| {
                    ["é", " ", "\n", "\n\n", "**", "*", "_", "`", "- "]
                        .map(|part| format!("{text}{part}"))
                })
                .collect();
            texts.extend(last.iter().cloned());
        }
        for text in texts {
            let ends: Vec<usize> = (0..=text.len())
                .filter(|at| text.is_char_boundary(*at))
                .collect();
            for (index, start) in ends.iter().enumerate() {
                for end in &ends[index..] {
                    for format in formats {
                        let edit = toggle_format(&text, *start..*end, format);
                        let mut next = text.clone();
                        next.replace_range(edit.range, &edit.text);
                        assert!(
                            next.get(edit.selection.clone()).is_some(),
                            "{format:?} on {text:?} at {start}..{end}: {:?} in {next:?}",
                            edit.selection
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn delimiters_stay_out_of_quote_marks() {
        check(
            MarkdownFormat::Bold,
            &[
                ("> «one two\n> »three four", "> **«one two»**\n> three four"),
                ("> one«\n> two»", "> one\n> **«two»**"),
                ("> **one\n> |two**", "> **one**\n> |**two**"),
                ("> **one|\n> two**", "> **one**|\n> **two**"),
                ("> one\n>| two", "> one\n> **|**two"),
                ("> «one\n> > two»", "> **«one**\n> > **two»**"),
                ("> - «one\n> > two»", "> - **«one**\n> > **two»**"),
            ],
        );
    }

    #[test]
    fn blank_lines_at_the_end_of_a_selection_are_left_out() {
        check(
            MarkdownFormat::Code,
            &[
                ("«one two\n\n»three", "`«one two»`\n\nthree"),
                ("«a\nb\n\n»c", "```\n«a\nb»\n```\n\nc"),
                ("```\n«a»\n```", "«a»"),
            ],
        );
    }

    #[test]
    fn the_same_command_twice_gives_the_text_back() {
        let mut texts = vec![String::new()];
        let mut last = texts.clone();
        for _ in 0..5 {
            last = last
                .iter()
                .flat_map(|text| {
                    ["é", " ", "\n", "\n\n", "> ", "- "].map(|part| format!("{text}{part}"))
                })
                .collect();
            texts.extend(last.iter().cloned());
        }
        for text in texts {
            let ends: Vec<usize> = (0..=text.len())
                .filter(|at| text.is_char_boundary(*at))
                .collect();
            for (index, start) in ends.iter().enumerate() {
                for end in &ends[index..] {
                    for format in [
                        MarkdownFormat::Bold,
                        MarkdownFormat::Italic,
                        MarkdownFormat::Code,
                    ] {
                        let once = toggle_format(&text, *start..*end, format);
                        let mut next = text.clone();
                        next.replace_range(once.range, &once.text);
                        let twice = toggle_format(&next, once.selection, format);
                        let mut back = next.clone();
                        back.replace_range(twice.range, &twice.text);
                        assert_eq!(back, text, "{format:?} at {start}..{end} gave {next:?}");
                    }
                }
            }
        }
    }
}
