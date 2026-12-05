//! Pure navigation helpers for Go to Line, Go to Symbol, and Breadcrumbs.

use lsp_types::{DocumentSymbol, DocumentSymbolResponse, Position, Range, SymbolKind};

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
}
