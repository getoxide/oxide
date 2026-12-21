//! Pure navigation helpers for Go to Line, Go to Symbol, Breadcrumbs, Locations, and
//! Workspace Symbols.

use std::collections::BTreeMap;

use lsp_types::{
    DocumentSymbol, DocumentSymbolResponse, LocationLink, OneOf, Position, Range, SymbolKind,
    WorkspaceSymbolResponse,
};

use crate::workspace_edit::resolve_project_uri;

/// Flattened representation of an LSP `DocumentSymbol` or `SymbolInformation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSymbolItem {
    pub name: String,
    pub detail: Option<String>,
    pub kind: SymbolKind,
    pub range: Range,
    pub selection_range: Range,
    pub depth: usize,
    pub container_name: Option<String>,
}

/// One resolved LSP target location confined to the active Project root (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationItem {
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub preview: String,
}

/// Target locations grouped by Project-relative file path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationGroup {
    pub path: String,
    pub items: Vec<LocationItem>,
}

/// Groups locations by file path (sorted) and sorts each file's items by `(line, col)`.
pub fn group_locations_by_file(items: &[LocationItem]) -> Vec<LocationGroup> {
    let mut map: BTreeMap<String, Vec<LocationItem>> = BTreeMap::new();
    for item in items {
        map.entry(item.path.clone()).or_default().push(item.clone());
    }
    map.into_iter()
        .map(|(path, mut group_items)| {
            group_items.sort_by_key(|it| (it.line, it.col, it.end_line, it.end_col));
            LocationGroup {
                path,
                items: group_items,
            }
        })
        .collect()
}

/// Extracts a trimmed single-line preview from `content` at 0-based `line`.
pub fn line_text_preview(content: &str, line: u32) -> String {
    content
        .lines()
        .nth(line as usize)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Validates every `LocationLink` against `root_path` (ADR-0016) and returns the confined
/// locations alongside the number of rejected URIs.
pub fn resolve_location_links(
    root_path: &str,
    links: Vec<LocationLink>,
) -> (Vec<LocationItem>, usize) {
    let mut kept = Vec::new();
    let mut rejected = 0usize;
    for link in links {
        match resolve_project_uri(root_path, &link.target_uri) {
            Ok(path) => {
                let range = link.target_selection_range;
                kept.push(LocationItem {
                    path,
                    line: range.start.line,
                    col: range.start.character,
                    end_line: range.end.line,
                    end_col: range.end.character,
                    preview: String::new(),
                });
            }
            Err(_) => rejected += 1,
        }
    }
    (kept, rejected)
}

/// One resolved `workspace/symbol` result confined to the active Project root (ADR-0016).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbolItem {
    pub name: String,
    pub kind: SymbolKind,
    pub container_name: Option<String>,
    pub path: String,
    pub range: Range,
}

/// Flattens a `WorkspaceSymbolResponse` while validating every URI against `root_path`
/// (ADR-0016). Returns `(kept_symbols, rejected_count)`.
pub fn resolve_workspace_symbols(
    root_path: &str,
    response: WorkspaceSymbolResponse,
) -> (Vec<WorkspaceSymbolItem>, usize) {
    let mut kept = Vec::new();
    let mut rejected = 0usize;
    match response {
        WorkspaceSymbolResponse::Flat(infos) => {
            for info in infos {
                match resolve_project_uri(root_path, &info.location.uri) {
                    Ok(path) => kept.push(WorkspaceSymbolItem {
                        name: info.name,
                        kind: info.kind,
                        container_name: info.container_name,
                        path,
                        range: info.location.range,
                    }),
                    Err(_) => rejected += 1,
                }
            }
        }
        WorkspaceSymbolResponse::Nested(symbols) => {
            for sym in symbols {
                let (uri, range) = match sym.location {
                    OneOf::Left(loc) => (loc.uri, loc.range),
                    OneOf::Right(ws_loc) => (ws_loc.uri, Range::default()),
                };
                match resolve_project_uri(root_path, &uri) {
                    Ok(path) => kept.push(WorkspaceSymbolItem {
                        name: sym.name,
                        kind: sym.kind,
                        container_name: sym.container_name,
                        path,
                        range,
                    }),
                    Err(_) => rejected += 1,
                }
            }
        }
    }
    (kept, rejected)
}

/// Parses 1-based `line` or `line:col` input (with optional leading `:`).
pub fn parse_line_col_input(input: &str) -> Option<(u32, Option<u32>)> {
    let trimmed = input.trim();
    let body = trimmed.strip_prefix(':').unwrap_or(trimmed).trim();
    if body.is_empty() {
        return None;
    }
    if let Some((line_str, col_str)) = body.split_once(':') {
        if col_str.contains(':') {
            return None;
        }
        let line = line_str.trim().parse::<u32>().ok()?;
        let col_trimmed = col_str.trim();
        if col_trimmed.is_empty() {
            return Some((line, None));
        }
        let col = col_trimmed.parse::<u32>().ok()?;
        Some((line, Some(col)))
    } else {
        let line = body.parse::<u32>().ok()?;
        Some((line, None))
    }
}

/// Converts 1-based `(line, col)` to 0-based `(line, col)` clamped to `text` bounds.
pub fn clamp_line_col(text: &str, line_1based: u32, col_1based: Option<u32>) -> (u32, u32) {
    let lines: Vec<&str> = text.split('\n').collect();
    let max_line = lines.len().saturating_sub(1);
    let line_idx = (line_1based.max(1).saturating_sub(1) as usize).min(max_line);
    let line_str = lines[line_idx]
        .strip_suffix('\r')
        .unwrap_or(lines[line_idx]);
    let max_col = line_str.encode_utf16().count() as u32;
    let col_idx = col_1based
        .unwrap_or(1)
        .max(1)
        .saturating_sub(1)
        .min(max_col);
    (line_idx as u32, col_idx)
}

/// Flattens either hierarchical `DocumentSymbol` trees or flat `SymbolInformation` lists.
pub fn flatten_document_symbols(response: DocumentSymbolResponse) -> Vec<DocumentSymbolItem> {
    let mut out = Vec::new();
    match response {
        DocumentSymbolResponse::Nested(symbols) => {
            for sym in symbols {
                push_nested_symbol(&sym, 0, None, &mut out);
            }
        }
        DocumentSymbolResponse::Flat(infos) => {
            for info in infos {
                out.push(DocumentSymbolItem {
                    name: info.name,
                    detail: None,
                    kind: info.kind,
                    range: info.location.range,
                    selection_range: info.location.range,
                    depth: 0,
                    container_name: info.container_name,
                });
            }
        }
    }
    out
}

fn push_nested_symbol(
    sym: &DocumentSymbol,
    depth: usize,
    container_name: Option<String>,
    out: &mut Vec<DocumentSymbolItem>,
) {
    out.push(DocumentSymbolItem {
        name: sym.name.clone(),
        detail: sym.detail.clone(),
        kind: sym.kind,
        range: sym.range,
        selection_range: sym.selection_range,
        depth,
        container_name,
    });
    if let Some(children) = &sym.children {
        for child in children {
            push_nested_symbol(child, depth + 1, Some(sym.name.clone()), out);
        }
    }
}

/// Filters flattened symbols case-insensitively by `name` or `container_name`.
pub fn filter_document_symbols(
    symbols: &[DocumentSymbolItem],
    query: &str,
) -> Vec<DocumentSymbolItem> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return symbols.to_vec();
    }
    symbols
        .iter()
        .filter(|sym| {
            sym.name.to_lowercase().contains(&needle)
                || sym
                    .container_name
                    .as_ref()
                    .is_some_and(|c| c.to_lowercase().contains(&needle))
        })
        .cloned()
        .collect()
}

/// Returns a compact kind indicator label for a `SymbolKind`.
pub fn symbol_kind_label(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::FILE => "file",
        SymbolKind::MODULE => "mod",
        SymbolKind::NAMESPACE => "ns",
        SymbolKind::PACKAGE => "pkg",
        SymbolKind::CLASS => "class",
        SymbolKind::METHOD => "method",
        SymbolKind::PROPERTY => "prop",
        SymbolKind::FIELD => "field",
        SymbolKind::CONSTRUCTOR => "ctor",
        SymbolKind::ENUM => "enum",
        SymbolKind::INTERFACE => "iface",
        SymbolKind::FUNCTION => "fn",
        SymbolKind::VARIABLE => "var",
        SymbolKind::CONSTANT => "const",
        SymbolKind::STRING => "str",
        SymbolKind::NUMBER => "num",
        SymbolKind::BOOLEAN => "bool",
        SymbolKind::ARRAY => "arr",
        SymbolKind::OBJECT => "obj",
        SymbolKind::KEY => "key",
        SymbolKind::NULL => "null",
        SymbolKind::ENUM_MEMBER => "variant",
        SymbolKind::STRUCT => "struct",
        SymbolKind::EVENT => "event",
        SymbolKind::OPERATOR => "op",
        SymbolKind::TYPE_PARAMETER => "type",
        _ => "sym",
    }
}

/// Returns the enclosing symbol chain at `(line, col)` ordered outermost to innermost.
pub fn enclosing_symbol_chain(
    symbols: &[DocumentSymbolItem],
    line: u32,
    col: u32,
) -> Vec<&DocumentSymbolItem> {
    let pos = Position::new(line, col);
    let mut matching: Vec<&DocumentSymbolItem> = symbols
        .iter()
        .filter(|sym| sym.range.start <= pos && pos <= sym.range.end)
        .collect();
    matching.sort_by_key(|sym| {
        let line_span = sym.range.end.line.saturating_sub(sym.range.start.line);
        let char_span = if line_span == 0 {
            sym.range
                .end
                .character
                .saturating_sub(sym.range.start.character)
        } else {
            u32::MAX
        };
        (
            sym.depth,
            std::cmp::Reverse(line_span),
            std::cmp::Reverse(char_span),
        )
    });
    matching
}

/// Splits a relative file path into displayable segments.
pub fn path_segments(rel_path: &str) -> Vec<&str> {
    rel_path
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty())
        .collect()
}

/// Returns symbols sharing the same nesting `depth` and `container_name` as `target`.
pub fn sibling_symbols<'a>(
    symbols: &'a [DocumentSymbolItem],
    target: &DocumentSymbolItem,
) -> Vec<&'a DocumentSymbolItem> {
    symbols
        .iter()
        .filter(|sym| sym.depth == target.depth && sym.container_name == target.container_name)
        .collect()
}

/// Parsed Quick Open input mode based on its leading prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickOpenMode {
    Files(String),
    GoToLine(String),
    Symbols(String),
    /// Hook point for Workspace Symbols (`#query`), wired by #947.
    WorkspaceSymbols(String),
}

/// Parses a Quick Open input string into its active mode.
pub fn parse_quick_open_query(input: &str) -> QuickOpenMode {
    let trimmed = input.trim();
    if trimmed.starts_with(':') {
        QuickOpenMode::GoToLine(trimmed.to_string())
    } else if let Some(rest) = trimmed.strip_prefix('@') {
        QuickOpenMode::Symbols(rest.trim().to_string())
    } else if let Some(rest) = trimmed.strip_prefix('#') {
        QuickOpenMode::WorkspaceSymbols(rest.trim().to_string())
    } else {
        QuickOpenMode::Files(trimmed.to_string())
    }
}

/// A ranked Quick Open file match with matched UTF-8 character indices in `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickOpenMatch {
    pub path: String,
    pub score: i64,
    pub matched_indices: Vec<usize>,
}

const SCORE_FILENAME_BONUS: i64 = 18;
const SCORE_WORD_BOUNDARY: i64 = 16;
const SCORE_CAMEL_CASE: i64 = 14;
const SCORE_CONSECUTIVE: i64 = 12;
const SCORE_EXACT_CASE: i64 = 2;
const SCORE_GAP_PENALTY: i64 = 1;
const SCORE_BASENAME_EXACT_PREFIX: i64 = 25;

fn is_separator(ch: char) -> bool {
    matches!(ch, '/' | '\\')
}

fn is_word_delimiter(ch: char) -> bool {
    matches!(ch, '/' | '\\' | '_' | '-' | '.' | ' ')
}

fn fuzzy_char_bonus(chars: &[char], idx: usize, basename_start: usize, exact_case: bool) -> i64 {
    let ch = chars[idx];
    let mut bonus = if idx >= basename_start {
        SCORE_FILENAME_BONUS
    } else {
        0
    };
    if idx == 0 || idx == basename_start {
        bonus += SCORE_WORD_BOUNDARY;
    } else {
        let prev = chars[idx - 1];
        if is_word_delimiter(prev) {
            bonus += SCORE_WORD_BOUNDARY;
        } else if prev.is_lowercase() && ch.is_uppercase() {
            bonus += SCORE_CAMEL_CASE;
        }
    }
    if exact_case {
        bonus += SCORE_EXACT_CASE;
    }
    bonus
}

/// Fast ASCII-aware check that `query_lower` is a subsequence of `path`.
fn is_subsequence_fast(path: &str, query_lower: &str) -> bool {
    if query_lower.is_ascii() && path.is_ascii() {
        let mut qi = query_lower.as_bytes().iter().copied();
        let Some(mut target) = qi.next() else {
            return true;
        };
        for b in path.as_bytes() {
            if b.to_ascii_lowercase() == target {
                if let Some(next) = qi.next() {
                    target = next;
                } else {
                    return true;
                }
            }
        }
        return false;
    }
    let mut qi = query_lower.chars();
    let Some(mut target) = qi.next() else {
        return true;
    };
    for ch in path.chars() {
        if ch.to_lowercase().next() == Some(target) {
            if let Some(next) = qi.next() {
                target = next;
            } else {
                return true;
            }
        }
    }
    false
}

/// Scores `path` against `query` using VS Code-style fuzzy matching.
///
/// Returns `(score, matched_char_indices)` if `query` is a case-insensitive subsequence of `path`.
pub fn fuzzy_score_path(path: &str, query: &str) -> Option<(i64, Vec<usize>)> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some((0, Vec::new()));
    }
    let query_lower = trimmed.to_lowercase();
    if !is_subsequence_fast(path, &query_lower) {
        return None;
    }

    let q_chars: Vec<char> = trimmed.chars().collect();
    let q_lower: Vec<char> = query_lower.chars().collect();
    let p_chars: Vec<char> = path.chars().collect();
    let m = q_chars.len();
    let n = p_chars.len();
    if m == 0 || m > n {
        return None;
    }

    let basename_start = p_chars
        .iter()
        .rposition(|&c| is_separator(c))
        .map_or(0, |i| i + 1);

    // For very long paths, fall back to a greedy boundary-preferring pass to stay O(n).
    if m * n > 4096 {
        let mut matched = Vec::with_capacity(m);
        let mut score = 0i64;
        let mut qi = 0usize;
        let mut prev_match: Option<usize> = None;
        for (pi, &ch) in p_chars.iter().enumerate() {
            if qi < m && ch.to_lowercase().next() == Some(q_lower[qi]) {
                let exact = ch == q_chars[qi];
                let mut b = fuzzy_char_bonus(&p_chars, pi, basename_start, exact);
                if let Some(prev) = prev_match {
                    if pi == prev + 1 {
                        b += SCORE_CONSECUTIVE;
                    } else {
                        b -= ((pi - prev - 1) as i64).min(8) * SCORE_GAP_PENALTY;
                    }
                }
                score += b;
                matched.push(pi);
                prev_match = Some(pi);
                qi += 1;
            }
        }
        return if qi == m {
            Some((score - (n as i64) / 4, matched))
        } else {
            None
        };
    }

    // Dynamic programming: dp_match[i][j] = best score matching q[0..=i] ending at p[j].
    // dp_best[i][j] = max_{k <= j} dp_match[i][k], with backpointer in best_idx.
    const NEG_INF: i64 = i64::MIN / 4;
    let mut prev_row = vec![NEG_INF; n];
    let mut curr_row = vec![NEG_INF; n];
    let mut backptr = vec![usize::MAX; m * n];

    for j in 0..n {
        if p_chars[j].to_lowercase().next() == Some(q_lower[0]) {
            let exact = p_chars[j] == q_chars[0];
            let mut s = fuzzy_char_bonus(&p_chars, j, basename_start, exact);
            if j == basename_start {
                s += SCORE_BASENAME_EXACT_PREFIX;
            }
            prev_row[j] = s;
        }
    }

    for i in 1..m {
        curr_row.fill(NEG_INF);
        let mut best_prev_score = NEG_INF;
        let mut best_prev_idx = usize::MAX;
        for j in 0..n {
            if j > 0 && prev_row[j - 1] > NEG_INF {
                let candidate = prev_row[j - 1];
                if candidate > best_prev_score {
                    best_prev_score = candidate;
                    best_prev_idx = j - 1;
                }
            }
            if best_prev_idx != usize::MAX && p_chars[j].to_lowercase().next() == Some(q_lower[i]) {
                let exact = p_chars[j] == q_chars[i];
                let base_bonus = fuzzy_char_bonus(&p_chars, j, basename_start, exact);
                // Prefer consecutive match directly from prev_row[j - 1] when higher.
                let from_consec = if j > 0 && prev_row[j - 1] > NEG_INF {
                    prev_row[j - 1] + base_bonus + SCORE_CONSECUTIVE
                } else {
                    NEG_INF
                };
                let gap = j.saturating_sub(best_prev_idx + 1) as i64;
                let from_best = best_prev_score + base_bonus - gap.min(8) * SCORE_GAP_PENALTY;
                if from_consec >= from_best {
                    curr_row[j] = from_consec;
                    backptr[i * n + j] = j - 1;
                } else {
                    curr_row[j] = from_best;
                    backptr[i * n + j] = best_prev_idx;
                }
            }
        }
        std::mem::swap(&mut prev_row, &mut curr_row);
    }

    let (mut best_end, mut best_score) = (0usize, NEG_INF);
    for (j, &s) in prev_row.iter().enumerate() {
        if s > best_score {
            best_score = s;
            best_end = j;
        }
    }
    if best_score <= NEG_INF / 2 {
        return None;
    }

    let mut indices = vec![0usize; m];
    let mut cur = best_end;
    for i in (0..m).rev() {
        indices[i] = cur;
        if i > 0 {
            cur = backptr[i * n + cur];
        }
    }

    // Mild length tiebreaker so shorter paths beat longer paths with identical match bonuses.
    let final_score = best_score - (n as i64) / 4;
    Some((final_score, indices))
}

/// Ranks `files` for Quick Open using fuzzy scoring and MRU recency order.
pub fn rank_quick_open_files(
    files: &[String],
    query: &str,
    mru: &[String],
    limit: usize,
) -> Vec<QuickOpenMatch> {
    if limit == 0 {
        return Vec::new();
    }
    let mru_rank: std::collections::HashMap<&str, usize> = mru
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.as_str(), idx))
        .collect();

    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut ranked: Vec<(usize, usize, &str)> = files
            .iter()
            .enumerate()
            .map(|(orig_idx, p)| {
                let recency = mru_rank.get(p.as_str()).copied().unwrap_or(usize::MAX);
                (recency, orig_idx, p.as_str())
            })
            .collect();
        ranked.sort_by_key(|&(recency, orig_idx, _)| (recency, orig_idx));
        return ranked
            .into_iter()
            .take(limit)
            .map(|(_, _, p)| QuickOpenMatch {
                path: p.to_string(),
                score: 0,
                matched_indices: Vec::new(),
            })
            .collect();
    }

    let mut matches: Vec<(i64, usize, QuickOpenMatch)> = Vec::new();
    for path in files {
        if let Some((score, matched_indices)) = fuzzy_score_path(path, trimmed) {
            let recency = mru_rank.get(path.as_str()).copied().unwrap_or(usize::MAX);
            matches.push((
                score,
                recency,
                QuickOpenMatch {
                    path: path.clone(),
                    score,
                    matched_indices,
                },
            ));
        }
    }
    matches.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.path.len().cmp(&b.2.path.len()))
            .then_with(|| a.2.path.cmp(&b.2.path))
    });
    matches.into_iter().take(limit).map(|(_, _, m)| m).collect()
}

#[cfg(test)]
mod tests {
    use lsp_types::{DocumentSymbol, Location, SymbolInformation, Uri};

    use super::*;

    #[test]
    fn parses_line_and_line_col_inputs() {
        assert_eq!(parse_line_col_input("15"), Some((15, None)));
        assert_eq!(parse_line_col_input("15:4"), Some((15, Some(4))));
        assert_eq!(parse_line_col_input(":42"), Some((42, None)));
        assert_eq!(parse_line_col_input(":42:10"), Some((42, Some(10))));
        assert_eq!(parse_line_col_input("  : 7 : 3 "), Some((7, Some(3))));
        assert_eq!(parse_line_col_input("15:"), Some((15, None)));
        assert_eq!(parse_line_col_input(""), None);
        assert_eq!(parse_line_col_input(":"), None);
        assert_eq!(parse_line_col_input(":abc"), None);
        assert_eq!(parse_line_col_input("1:2:3"), None);
    }

    #[test]
    fn clamps_line_and_column_to_buffer_bounds() {
        let text = "alpha\nbeta gamma\n";
        assert_eq!(clamp_line_col(text, 0, None), (0, 0));
        assert_eq!(clamp_line_col(text, 1, None), (0, 0));
        assert_eq!(clamp_line_col(text, 2, Some(6)), (1, 5));
        assert_eq!(clamp_line_col(text, 2, Some(999)), (1, 10));
        assert_eq!(clamp_line_col(text, 999, Some(5)), (2, 0));
    }

    #[test]
    fn flattens_nested_and_flat_document_symbols_and_finds_enclosing_chain() {
        let nested = DocumentSymbolResponse::Nested(vec![
            #[allow(deprecated)]
            DocumentSymbol {
                name: "Outer".to_string(),
                detail: None,
                kind: SymbolKind::CLASS,
                tags: None,
                deprecated: None,
                range: Range::new(Position::new(0, 0), Position::new(10, 1)),
                selection_range: Range::new(Position::new(0, 6), Position::new(0, 11)),
                children: Some(vec![
                    #[allow(deprecated)]
                    DocumentSymbol {
                        name: "inner".to_string(),
                        detail: Some("fn".to_string()),
                        kind: SymbolKind::METHOD,
                        tags: None,
                        deprecated: None,
                        range: Range::new(Position::new(2, 4), Position::new(6, 5)),
                        selection_range: Range::new(Position::new(2, 8), Position::new(2, 13)),
                        children: None,
                    },
                ]),
            },
        ]);

        let items = flatten_document_symbols(nested);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "Outer");
        assert_eq!(items[0].depth, 0);
        assert_eq!(items[1].name, "inner");
        assert_eq!(items[1].depth, 1);
        assert_eq!(items[1].container_name.as_deref(), Some("Outer"));

        let chain = enclosing_symbol_chain(&items, 4, 8);
        let names: Vec<&str> = chain.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Outer", "inner"]);

        let outer_only = enclosing_symbol_chain(&items, 1, 0);
        let outer_names: Vec<&str> = outer_only.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(outer_names, vec!["Outer"]);

        let uri: Uri = "file:///tmp/main.py".parse().expect("uri");
        #[allow(deprecated)]
        let flat = DocumentSymbolResponse::Flat(vec![SymbolInformation {
            name: "top_fn".to_string(),
            kind: SymbolKind::FUNCTION,
            tags: None,
            deprecated: None,
            location: Location::new(uri, Range::new(Position::new(0, 0), Position::new(3, 1))),
            container_name: None,
        }]);
        let flat_items = flatten_document_symbols(flat);
        assert_eq!(flat_items.len(), 1);
        assert_eq!(flat_items[0].name, "top_fn");
        assert_eq!(symbol_kind_label(flat_items[0].kind), "fn");
    }

    #[test]
    fn filters_document_symbols_case_insensitively() {
        let items = vec![
            DocumentSymbolItem {
                name: "Alpha".to_string(),
                detail: None,
                kind: SymbolKind::CLASS,
                range: Range::new(Position::new(0, 0), Position::new(5, 0)),
                selection_range: Range::new(Position::new(0, 6), Position::new(0, 11)),
                depth: 0,
                container_name: None,
            },
            DocumentSymbolItem {
                name: "helper".to_string(),
                detail: None,
                kind: SymbolKind::METHOD,
                range: Range::new(Position::new(1, 4), Position::new(3, 4)),
                selection_range: Range::new(Position::new(1, 8), Position::new(1, 14)),
                depth: 1,
                container_name: Some("Alpha".to_string()),
            },
        ];
        assert_eq!(filter_document_symbols(&items, "").len(), 2);
        assert_eq!(filter_document_symbols(&items, "HELP").len(), 1);
        assert_eq!(filter_document_symbols(&items, "alpha").len(), 2);
        assert_eq!(filter_document_symbols(&items, "zzz").len(), 0);
    }

    #[test]
    fn parses_quick_open_prefixes_including_workspace_symbol_hook() {
        assert_eq!(
            parse_quick_open_query(""),
            QuickOpenMode::Files(String::new())
        );
        assert_eq!(
            parse_quick_open_query("src/main.rs"),
            QuickOpenMode::Files("src/main.rs".to_string())
        );
        assert_eq!(
            parse_quick_open_query(":42:10"),
            QuickOpenMode::GoToLine(":42:10".to_string())
        );
        assert_eq!(
            parse_quick_open_query("  :12 "),
            QuickOpenMode::GoToLine(":12".to_string())
        );
        assert_eq!(
            parse_quick_open_query("@render"),
            QuickOpenMode::Symbols("render".to_string())
        );
        assert_eq!(
            parse_quick_open_query("@"),
            QuickOpenMode::Symbols(String::new())
        );
        assert_eq!(
            parse_quick_open_query("#Workbench"),
            QuickOpenMode::WorkspaceSymbols("Workbench".to_string())
        );
    }

    #[test]
    fn fuzzy_quick_open_ranks_filename_boundaries_consecutive_and_mru() {
        let files = vec![
            "crates/alpha/src/other_quick_helper.rs".to_string(),
            "crates/beta/src/quick_open.rs".to_string(),
            "docs/notes_on_qo.md".to_string(),
            "crates/gamma/src/QuickOpenModal.rs".to_string(),
        ];

        // Empty query puts MRU files first in recency order.
        let mru = vec![
            "crates/gamma/src/QuickOpenModal.rs".to_string(),
            "docs/notes_on_qo.md".to_string(),
            "nonexistent.rs".to_string(),
        ];
        let empty_ranked = rank_quick_open_files(&files, "", &mru, 10);
        assert_eq!(
            empty_ranked
                .iter()
                .map(|m| m.path.as_str())
                .collect::<Vec<_>>(),
            vec![
                "crates/gamma/src/QuickOpenModal.rs",
                "docs/notes_on_qo.md",
                "crates/alpha/src/other_quick_helper.rs",
                "crates/beta/src/quick_open.rs",
            ]
        );
        assert!(empty_ranked.iter().all(|m| m.matched_indices.is_empty()));

        // "qo" prefers basename word-boundary matches (quick_open.rs, QuickOpenModal.rs)
        // over a mid-filename match in docs/notes_on_qo.md or scattered chars.
        let qo = rank_quick_open_files(&files, "qo", &[], 10);
        let qo_paths: Vec<&str> = qo.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(qo_paths[0], "crates/beta/src/quick_open.rs");
        assert!(qo_paths.contains(&"crates/gamma/src/QuickOpenModal.rs"));
        assert!(!qo[0].matched_indices.is_empty());
        // Verify matched_indices point to 'q' and 'o' in quick_open.rs.
        let first_chars: Vec<char> = qo[0].path.chars().collect();
        let matched_str: String = qo[0]
            .matched_indices
            .iter()
            .map(|&i| first_chars[i].to_ascii_lowercase())
            .collect();
        assert_eq!(matched_str, "qo");

        // camelCase "QOM" matches QuickOpenModal.rs cleanly.
        let qom = rank_quick_open_files(&files, "QOM", &[], 10);
        assert_eq!(qom[0].path, "crates/gamma/src/QuickOpenModal.rs");

        // Tied scores break by MRU recency.
        let tied = vec!["a/item.rs".to_string(), "b/item.rs".to_string()];
        let tied_ranked = rank_quick_open_files(&tied, "item", &["b/item.rs".to_string()], 10);
        assert_eq!(tied_ranked[0].path, "b/item.rs");

        // Subsequence must match in order; miss returns empty.
        assert!(fuzzy_score_path("src/alpha.rs", "zxy").is_none());
    }

    #[test]
    fn finds_sibling_symbols_with_matching_depth_and_container() {
        let sym =
            |name: &str, depth: usize, container: Option<&str>, line: u32| DocumentSymbolItem {
                name: name.to_string(),
                detail: None,
                kind: SymbolKind::METHOD,
                range: Range::new(Position::new(line, 0), Position::new(line + 2, 0)),
                selection_range: Range::new(
                    Position::new(line, 0),
                    Position::new(line, name.len() as u32),
                ),
                depth,
                container_name: container.map(str::to_string),
            };
        let items = vec![
            sym("Alpha", 0, None, 0),
            sym("one", 1, Some("Alpha"), 1),
            sym("two", 1, Some("Alpha"), 4),
            sym("Beta", 0, None, 10),
            sym("other", 1, Some("Beta"), 11),
        ];
        let sibs = sibling_symbols(&items, &items[1]);
        assert_eq!(
            sibs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        let top = sibling_symbols(&items, &items[0]);
        assert_eq!(
            top.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["Alpha", "Beta"]
        );
    }

    #[test]
    fn groups_locations_by_file_in_sorted_order_and_by_position() {
        let items = vec![
            LocationItem {
                path: "src/b.rs".to_string(),
                line: 10,
                col: 4,
                end_line: 10,
                end_col: 8,
                preview: "foo();".to_string(),
            },
            LocationItem {
                path: "src/a.rs".to_string(),
                line: 5,
                col: 2,
                end_line: 5,
                end_col: 6,
                preview: "bar();".to_string(),
            },
            LocationItem {
                path: "src/a.rs".to_string(),
                line: 1,
                col: 0,
                end_line: 1,
                end_col: 4,
                preview: "fn foo() {}".to_string(),
            },
        ];
        let groups = group_locations_by_file(&items);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].path, "src/a.rs");
        assert_eq!(groups[0].items.len(), 2);
        assert_eq!(groups[0].items[0].line, 1);
        assert_eq!(groups[0].items[1].line, 5);
        assert_eq!(groups[1].path, "src/b.rs");
        assert_eq!(groups[1].items.len(), 1);
    }

    #[test]
    fn resolves_workspace_symbols_and_rejects_uris_outside_project_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let project = temp.path().join("proj");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(project.join("src")).expect("mkdir proj/src");
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        let inside_file = project.join("src/lib.rs");
        let outside_file = outside.join("secret.rs");
        std::fs::write(&inside_file, "pub fn alpha() {}\n").expect("write inside");
        std::fs::write(&outside_file, "pub fn leak() {}\n").expect("write outside");

        let to_uri = |p: &std::path::Path| -> Uri {
            url::Url::from_file_path(p)
                .expect("file url")
                .as_str()
                .parse()
                .expect("uri")
        };

        #[allow(deprecated)]
        let flat = WorkspaceSymbolResponse::Flat(vec![
            SymbolInformation {
                name: "alpha".to_string(),
                kind: SymbolKind::FUNCTION,
                tags: None,
                deprecated: None,
                location: Location::new(
                    to_uri(&inside_file),
                    Range::new(Position::new(0, 7), Position::new(0, 12)),
                ),
                container_name: Some("crate".to_string()),
            },
            SymbolInformation {
                name: "leak".to_string(),
                kind: SymbolKind::FUNCTION,
                tags: None,
                deprecated: None,
                location: Location::new(
                    to_uri(&outside_file),
                    Range::new(Position::new(0, 7), Position::new(0, 11)),
                ),
                container_name: None,
            },
        ]);

        let (kept, rejected) = resolve_workspace_symbols(project.to_str().unwrap(), flat);
        assert_eq!(rejected, 1);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].name, "alpha");
        assert_eq!(kept[0].path, "src/lib.rs");
        assert_eq!(kept[0].container_name.as_deref(), Some("crate"));
        assert_eq!(kept[0].range.start, Position::new(0, 7));

        let nested = WorkspaceSymbolResponse::Nested(vec![lsp_types::WorkspaceSymbol {
            name: "AlphaStruct".to_string(),
            kind: SymbolKind::STRUCT,
            tags: None,
            container_name: None,
            location: OneOf::Left(Location::new(
                to_uri(&inside_file),
                Range::new(Position::new(0, 0), Position::new(0, 11)),
            )),
            data: None,
        }]);
        let (kept_nested, rejected_nested) =
            resolve_workspace_symbols(project.to_str().unwrap(), nested);
        assert_eq!(rejected_nested, 0);
        assert_eq!(kept_nested.len(), 1);
        assert_eq!(kept_nested[0].name, "AlphaStruct");
        assert_eq!(kept_nested[0].path, "src/lib.rs");
    }
}
