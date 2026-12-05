//! LSP snippet placeholder parsing and per-tab tabstop navigation state.

use std::ops::Range;

/// A single tabstop in an expanded snippet, with byte offsets relative to either
/// the expanded snippet text or the document buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetTabstop {
    pub index: u32,
    pub range: Range<usize>,
}

/// Result of expanding an LSP snippet string into plain text + ordered tabstops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSnippet {
    pub text: String,
    /// Ordered tabstops: `1, 2, ...`, followed by `0` (final exit position).
    pub tabstops: Vec<SnippetTabstop>,
}

/// Active per-tab snippet navigation session.
#[derive(Debug, Clone)]
pub struct SnippetSession {
    pub tabstops: Vec<SnippetTabstop>,
    pub current: usize,
}

impl SnippetSession {
    /// Starts a session from a `ParsedSnippet` inserted at `insert_start` in the buffer.
    /// Returns `(session, initial_selection)`. If there are no non-zero tabstops,
    /// `session` is `None` (cursor is placed directly at `$0`).
    pub fn start(parsed: &ParsedSnippet, insert_start: usize) -> (Option<Self>, Range<usize>) {
        let shifted: Vec<SnippetTabstop> = parsed
            .tabstops
            .iter()
            .map(|ts| SnippetTabstop {
                index: ts.index,
                range: (insert_start + ts.range.start)..(insert_start + ts.range.end),
            })
            .collect();

        let Some(first) = shifted.first() else {
            let end = insert_start + parsed.text.len();
            return (None, end..end);
        };
        let initial_selection = first.range.clone();
        if first.index == 0 || shifted.len() <= 1 {
            // Only `$0` (or a single tabstop with no `$0` after it? Wait: `parse_snippet`
            // always appends `$0` at the end if missing, so `shifted.len() == 1` means only `$0`).
            return (None, initial_selection);
        }
        (
            Some(Self {
                tabstops: shifted,
                current: 0,
            }),
            initial_selection,
        )
    }

    pub fn active_range(&self) -> Option<&Range<usize>> {
        self.tabstops.get(self.current).map(|ts| &ts.range)
    }

    /// Returns `true` if `selection` is still inside the active tabstop.
    pub fn contains_selection(&self, selection: &Range<usize>) -> bool {
        let Some(active) = self.active_range() else {
            return false;
        };
        selection.start >= active.start && selection.end <= active.end
    }

    /// Adjusts tabstop ranges after a single buffer edit from `old_text` to `new_text`.
    /// Returns `false` if the edit occurred outside the active tabstop (ending the session).
    pub fn apply_text_change(&mut self, old_text: &str, new_text: &str) -> bool {
        let (old_range, delta) = single_edit_span(old_text, new_text);
        let Some(active) = self.tabstops.get(self.current) else {
            return false;
        };
        if old_range.start < active.range.start || old_range.end > active.range.end {
            return false;
        }
        let active_idx = self.current;
        let old_active_end = active.range.end;

        for (i, ts) in self.tabstops.iter_mut().enumerate() {
            if i == active_idx {
                ts.range.end = adjust_offset(ts.range.end, delta);
            } else if ts.range.start >= old_active_end {
                ts.range.start = adjust_offset(ts.range.start, delta);
                ts.range.end = adjust_offset(ts.range.end, delta);
            } else if ts.range.end > old_range.start {
                // Nested or enclosing tabstop: adjust end.
                ts.range.end = adjust_offset(ts.range.end, delta);
            }
        }
        true
    }

    /// Advances to the next tabstop. Returns `(next_selection, keep_session)`.
    /// Reaching `$0` returns `keep_session = false`.
    pub fn advance(&mut self) -> (Range<usize>, bool) {
        if self.current + 1 >= self.tabstops.len() {
            let end = self
                .tabstops
                .last()
                .map(|ts| ts.range.clone())
                .unwrap_or(0..0);
            return (end, false);
        }
        self.current += 1;
        let next = &self.tabstops[self.current];
        let keep = next.index != 0 && self.current + 1 < self.tabstops.len();
        (next.range.clone(), keep)
    }

    /// Moves back to the previous tabstop, clamping at the first tabstop.
    pub fn retreat(&mut self) -> Range<usize> {
        if self.current > 0 {
            self.current -= 1;
        }
        self.tabstops[self.current].range.clone()
    }
}

fn adjust_offset(offset: usize, delta: isize) -> usize {
    (offset as isize + delta).max(0) as usize
}

/// Computes `(old_changed_range, byte_delta)` between `old_text` and `new_text`.
pub(crate) fn single_edit_span(old_text: &str, new_text: &str) -> (Range<usize>, isize) {
    let old_bytes = old_text.as_bytes();
    let new_bytes = new_text.as_bytes();
    let min_len = old_bytes.len().min(new_bytes.len());

    let mut prefix = 0;
    while prefix < min_len && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old_text.is_char_boundary(prefix) || !new_text.is_char_boundary(prefix)) {
        prefix -= 1;
    }

    let mut suffix = 0;
    let max_suffix = (old_bytes.len() - prefix).min(new_bytes.len() - prefix);
    while suffix < max_suffix
        && old_bytes[old_bytes.len() - 1 - suffix] == new_bytes[new_bytes.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!old_text.is_char_boundary(old_bytes.len() - suffix)
            || !new_text.is_char_boundary(new_bytes.len() - suffix))
    {
        suffix -= 1;
    }

    let old_end = old_bytes.len() - suffix;
    let delta = new_bytes.len() as isize - old_bytes.len() as isize;
    (prefix..old_end, delta)
}

/// Checks if the transition `old_text -> new_text` ending at `cursor` matches one of `candidates`.
/// Returns `(insert_start, matched_snippet)` on match.
pub fn detect_inserted_snippet(
    old_text: &str,
    new_text: &str,
    cursor: usize,
    candidates: &[ParsedSnippet],
) -> Option<(usize, ParsedSnippet)> {
    if candidates.is_empty() || cursor > new_text.len() {
        return None;
    }
    let (old_range, delta) = single_edit_span(old_text, new_text);
    let new_end = (old_range.end as isize + delta).max(0) as usize;
    let inserted_len = new_end.saturating_sub(old_range.start);
    if inserted_len == 0 {
        return None;
    }

    for parsed in candidates.iter().rev() {
        if parsed.text.is_empty() {
            continue;
        }
        let Some(insert_start) = cursor.checked_sub(parsed.text.len()) else {
            continue;
        };
        if !new_text.is_char_boundary(insert_start) || !new_text.is_char_boundary(cursor) {
            continue;
        }
        if &new_text[insert_start..cursor] != parsed.text.as_str() {
            continue;
        }
        if old_range.start >= insert_start
            && new_end <= cursor
            && (inserted_len >= 2 || inserted_len == parsed.text.len())
        {
            return Some((insert_start, parsed.clone()));
        }
    }
    None
}

/// Parses an LSP snippet string into plain text and ordered tabstops.
pub fn parse_snippet(input: &str) -> ParsedSnippet {
    let mut out = String::with_capacity(input.len());
    let mut raw_tabstops: Vec<SnippetTabstop> = Vec::new();
    let bytes = input.as_bytes();
    let mut pos = 0;
    parse_segment(bytes, &mut pos, false, &mut out, &mut raw_tabstops);

    // Sort tabstops: 1, 2, ..., then 0 at the end; preserve first occurrence per index.
    raw_tabstops.sort_by_key(|ts| (ts.index == 0, ts.index, ts.range.start));
    let mut tabstops: Vec<SnippetTabstop> = Vec::with_capacity(raw_tabstops.len());
    for ts in raw_tabstops {
        if !tabstops.iter().any(|existing| existing.index == ts.index) {
            tabstops.push(ts);
        }
    }
    if !tabstops.iter().any(|ts| ts.index == 0) {
        let end = out.len();
        tabstops.push(SnippetTabstop {
            index: 0,
            range: end..end,
        });
    }

    ParsedSnippet {
        text: out,
        tabstops,
    }
}

fn parse_segment(
    bytes: &[u8],
    pos: &mut usize,
    stop_at_brace: bool,
    out: &mut String,
    tabstops: &mut Vec<SnippetTabstop>,
) {
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if stop_at_brace && b == b'}' {
            *pos += 1;
            return;
        }
        if b == b'\\' && *pos + 1 < bytes.len() {
            let next = bytes[*pos + 1];
            if next == b'$' || next == b'\\' || (stop_at_brace && next == b'}') {
                out.push(next as char);
                *pos += 2;
                continue;
            }
        }
        if b == b'$' {
            if let Some(consumed) = try_parse_dollar(bytes, *pos, out, tabstops) {
                *pos = consumed;
                continue;
            }
        }
        // Copy a full UTF-8 character.
        let rest = std::str::from_utf8(&bytes[*pos..]).unwrap_or("");
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            *pos += ch.len_utf8();
        } else {
            *pos += 1;
        }
    }
}

fn try_parse_dollar(
    bytes: &[u8],
    start: usize,
    out: &mut String,
    tabstops: &mut Vec<SnippetTabstop>,
) -> Option<usize> {
    let mut p = start + 1;
    if p >= bytes.len() {
        return None;
    }
    if bytes[p] == b'{' {
        p += 1;
        let num_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if p == num_start {
            // Possibly `${VAR:default}` or `${VAR}`: fall back to literal if not numeric.
            return None;
        }
        let index: u32 = std::str::from_utf8(&bytes[num_start..p])
            .ok()?
            .parse()
            .ok()?;
        if p < bytes.len() && bytes[p] == b'}' {
            let offset = out.len();
            tabstops.push(SnippetTabstop {
                index,
                range: offset..offset,
            });
            return Some(p + 1);
        }
        if p < bytes.len() && bytes[p] == b':' {
            p += 1;
            let text_start = out.len();
            parse_segment(bytes, &mut p, true, out, tabstops);
            let text_end = out.len();
            tabstops.push(SnippetTabstop {
                index,
                range: text_start..text_end,
            });
            return Some(p);
        }
        if p < bytes.len() && bytes[p] == b'|' {
            // Choice `${1|a,b,c|}`: take first choice as placeholder text.
            p += 1;
            let choice_start = p;
            while p < bytes.len() && bytes[p] != b'|' {
                p += 1;
            }
            let choices = std::str::from_utf8(&bytes[choice_start..p]).unwrap_or("");
            let first = choices.split(',').next().unwrap_or("");
            let text_start = out.len();
            out.push_str(first);
            let text_end = out.len();
            if p < bytes.len() && bytes[p] == b'|' {
                p += 1;
            }
            if p < bytes.len() && bytes[p] == b'}' {
                p += 1;
            }
            tabstops.push(SnippetTabstop {
                index,
                range: text_start..text_end,
            });
            return Some(p);
        }
        return None;
    }

    // Simple `$N`
    let num_start = p;
    while p < bytes.len() && bytes[p].is_ascii_digit() {
        p += 1;
    }
    if p == num_start {
        return None;
    }
    let index: u32 = std::str::from_utf8(&bytes[num_start..p])
        .ok()?
        .parse()
        .ok()?;
    let offset = out.len();
    tabstops.push(SnippetTabstop {
        index,
        range: offset..offset,
    });
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_and_placeholder_snippets() {
        let p1 = parse_snippet("println!($1)$0");
        assert_eq!(p1.text, "println!()");
        assert_eq!(
            p1.tabstops,
            vec![
                SnippetTabstop {
                    index: 1,
                    range: 9..9
                },
                SnippetTabstop {
                    index: 0,
                    range: 10..10
                },
            ]
        );

        let p2 = parse_snippet("fn ${1:name}(${2:arg})$0");
        assert_eq!(p2.text, "fn name(arg)");
        assert_eq!(
            p2.tabstops,
            vec![
                SnippetTabstop {
                    index: 1,
                    range: 3..7
                },
                SnippetTabstop {
                    index: 2,
                    range: 8..11
                },
                SnippetTabstop {
                    index: 0,
                    range: 12..12
                },
            ]
        );
    }

    #[test]
    fn parses_escaped_dollars_out_of_order_and_implicit_zero() {
        let escaped = parse_snippet(r"cost is \$100 for ${2:b} and ${1:a}");
        assert_eq!(escaped.text, "cost is $100 for b and a");
        assert_eq!(
            escaped.tabstops,
            vec![
                SnippetTabstop {
                    index: 1,
                    range: 23..24
                },
                SnippetTabstop {
                    index: 2,
                    range: 17..18
                },
                SnippetTabstop {
                    index: 0,
                    range: 24..24
                },
            ]
        );
    }

    #[test]
    fn session_tracks_edits_and_tabstop_navigation() {
        let parsed = parse_snippet("fn ${1:name}(${2:arg})$0");
        let (session, init_sel) = SnippetSession::start(&parsed, 4);
        let mut session = session.expect("session started");
        assert_eq!(init_sel, 7..11); // "    fn name(arg)"

        // Typing "hello" replaces "name" (delta = +1).
        assert!(session.apply_text_change("    fn name(arg)", "    fn hello(arg)"));
        let (sel2, keep) = session.advance();
        assert!(keep);
        assert_eq!(sel2, 13..16); // "arg" shifted by +1

        // Shift+Tab returns to tabstop 1 ("hello").
        assert_eq!(session.retreat(), 7..12);

        // Advance to tabstop 2, then $0 ends session.
        let _ = session.advance();
        let (sel0, keep0) = session.advance();
        assert!(!keep0);
        assert_eq!(sel0, 17..17);
    }
}
