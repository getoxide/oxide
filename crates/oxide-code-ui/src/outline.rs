//! Local tree-sitter structural document outline fallback.
//!
//! Feeds both Go to Symbol (`Mod+Shift+O` / Quick Open `@`) and Breadcrumbs whenever no language
//! server is ready or the Project is in Restricted Mode.

use gpui_kit::component::highlighter::LanguageRegistry;
use lsp_types::{Position, Range, SymbolKind};
use oxide_code::navigation::DocumentSymbolItem;

/// Extracts structural document symbols from `text` using tree-sitter for `language`.
///
/// Returns an empty list if no grammar is registered or parsing fails.
pub fn extract_tree_sitter_outline(language: &str, text: &str) -> Vec<DocumentSymbolItem> {
    let Some(ts_lang) = LanguageRegistry::singleton()
        .language(language)
        .and_then(|cfg| cfg.language)
    else {
        return Vec::new();
    };

    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&ts_lang).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };

    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    if matches!(language, "markdown" | "md") {
        extract_markdown_headings(tree.root_node(), text, &lines, &mut out);
    } else {
        visit_node(tree.root_node(), text, &lines, 0, None, &mut out);
    }
    out
}

fn ts_point_to_lsp_position(point: tree_sitter::Point, lines: &[&str]) -> Position {
    let line_str = lines.get(point.row).copied().unwrap_or("");
    let byte_col = point.column.min(line_str.len());
    let mut safe_col = byte_col;
    while safe_col > 0 && !line_str.is_char_boundary(safe_col) {
        safe_col -= 1;
    }
    let utf16_col: usize = line_str[..safe_col].chars().map(char::len_utf16).sum();
    Position::new(point.row as u32, utf16_col as u32)
}

fn node_range(node: tree_sitter::Node<'_>, lines: &[&str]) -> Range {
    Range::new(
        ts_point_to_lsp_position(node.start_position(), lines),
        ts_point_to_lsp_position(node.end_position(), lines),
    )
}

fn node_text<'a>(node: tree_sitter::Node<'_>, source: &'a str) -> Option<&'a str> {
    source.get(node.start_byte()..node.end_byte())
}

fn extract_markdown_headings(
    root: tree_sitter::Node<'_>,
    source: &str,
    lines: &[&str],
    out: &mut Vec<DocumentSymbolItem>,
) {
    let mut stack = vec![root];
    let mut raw_headings: Vec<(usize, String, Range, Range)> = Vec::new();
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if kind == "atx_heading" {
            let Some(text) = node_text(node, source) else {
                continue;
            };
            let trimmed = text.trim();
            let hashes = trimmed.chars().take_while(|&c| c == '#').count();
            if (1..=6).contains(&hashes) {
                let title = trimmed[hashes..].trim().trim_end_matches('#').trim();
                if !title.is_empty() {
                    let r = node_range(node, lines);
                    raw_headings.push((hashes, title.to_string(), r, r));
                }
            }
            continue;
        }
        let count = node.child_count();
        for i in (0..count).rev() {
            if let Some(child) = node.child(i) {
                stack.push(child);
            }
        }
    }

    // Build nested heading ranges: each heading spans until the next heading of same or higher level.
    let end_pos = Position::new(
        lines.len().saturating_sub(1) as u32,
        lines.last().map_or(0, |l| l.encode_utf16().count() as u32),
    );
    let mut ancestor_stack: Vec<(usize, String)> = Vec::new();
    for (idx, (level, title, mut range, sel_range)) in raw_headings.iter().cloned().enumerate() {
        while ancestor_stack.last().is_some_and(|(lvl, _)| *lvl >= level) {
            ancestor_stack.pop();
        }
        if let Some((_, _, next_range, _)) = raw_headings[idx + 1..]
            .iter()
            .find(|(next_lvl, _, _, _)| *next_lvl <= level)
        {
            let prev_line = next_range.start.line.saturating_sub(1);
            if prev_line >= range.start.line {
                let col = lines
                    .get(prev_line as usize)
                    .map_or(0, |l| l.encode_utf16().count() as u32);
                range.end = Position::new(prev_line, col);
            } else {
                range.end = next_range.start;
            }
        } else {
            range.end = end_pos;
        }
        let depth = ancestor_stack.len();
        let container_name = ancestor_stack.last().map(|(_, name)| name.clone());
        out.push(DocumentSymbolItem {
            name: title.clone(),
            detail: Some(format!("h{level}")),
            kind: SymbolKind::STRING,
            range,
            selection_range: sel_range,
            depth,
            container_name,
        });
        ancestor_stack.push((level, title));
    }
}

fn classify_node<'a>(
    node: tree_sitter::Node<'a>,
    source: &'a str,
    container: Option<&str>,
) -> Option<(String, SymbolKind, tree_sitter::Node<'a>, bool)> {
    let kind = node.kind();
    let is_inside_type = container.is_some();

    let (sym_kind, recurse_children) = match kind {
        // Functions & methods
        "function_item" | "function_definition" | "function_declaration" => {
            if is_inside_type {
                (SymbolKind::METHOD, false)
            } else {
                (SymbolKind::FUNCTION, false)
            }
        }
        "method_definition" | "method_declaration" | "method_elem" => (SymbolKind::METHOD, false),
        "constructor_declaration" => (SymbolKind::CONSTRUCTOR, false),

        // Types / containers
        "struct_item" | "struct_specifier" | "struct_declaration" => (SymbolKind::STRUCT, true),
        "class_definition" | "class_declaration" | "class_specifier" => (SymbolKind::CLASS, true),
        "enum_item" | "enum_declaration" | "enum_specifier" => (SymbolKind::ENUM, true),
        "trait_item" | "interface_declaration" | "protocol_declaration" => {
            (SymbolKind::INTERFACE, true)
        }
        "mod_item" | "namespace_definition" | "module_declaration" => (SymbolKind::MODULE, true),
        "impl_item" => {
            let type_node = node.child_by_field_name("type")?;
            let trait_node = node.child_by_field_name("trait");
            let type_name = node_text(type_node, source)?.trim();
            let name = match trait_node.and_then(|t| node_text(t, source)) {
                Some(tr) => format!("impl {} for {}", tr.trim(), type_name),
                None => format!("impl {type_name}"),
            };
            return Some((name, SymbolKind::STRUCT, type_node, true));
        }
        "type_item" | "type_alias_declaration" | "type_spec" => (SymbolKind::TYPE_PARAMETER, false),
        "const_item" | "static_item" => (SymbolKind::CONSTANT, false),

        // Generic fallback for grammars with named structural nodes
        _ => {
            if kind.contains("function") {
                (SymbolKind::FUNCTION, false)
            } else if kind.contains("method") {
                (SymbolKind::METHOD, false)
            } else if kind.contains("class") {
                (SymbolKind::CLASS, true)
            } else if kind.contains("struct") {
                (SymbolKind::STRUCT, true)
            } else if kind.contains("enum") {
                (SymbolKind::ENUM, true)
            } else if kind.contains("interface") || kind.contains("trait") {
                (SymbolKind::INTERFACE, true)
            } else {
                return None;
            }
        }
    };

    let name_node = node
        .child_by_field_name("name")
        .or_else(|| find_declarator_name(node))?;
    let name = node_text(name_node, source)?.trim();
    if name.is_empty() {
        return None;
    }
    Some((name.to_string(), sym_kind, name_node, recurse_children))
}

/// Walks C/C++ style `declarator` chains (e.g. `function_declarator` -> `identifier`).
fn find_declarator_name(node: tree_sitter::Node<'_>) -> Option<tree_sitter::Node<'_>> {
    let mut current = node.child_by_field_name("declarator")?;
    for _ in 0..8 {
        if matches!(
            current.kind(),
            "identifier" | "field_identifier" | "qualified_identifier"
        ) {
            return Some(current);
        }
        if let Some(next) = current.child_by_field_name("declarator") {
            current = next;
        } else {
            return current.child_by_field_name("name");
        }
    }
    None
}

fn visit_node(
    node: tree_sitter::Node<'_>,
    source: &str,
    lines: &[&str],
    depth: usize,
    container: Option<&str>,
    out: &mut Vec<DocumentSymbolItem>,
) {
    if let Some((name, kind, name_node, recurse_children)) = classify_node(node, source, container)
    {
        let range = node_range(node, lines);
        let selection_range = node_range(name_node, lines);
        out.push(DocumentSymbolItem {
            name: name.clone(),
            detail: None,
            kind,
            range,
            selection_range,
            depth,
            container_name: container.map(str::to_string),
        });
        if recurse_children {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                visit_node(child, source, lines, depth + 1, Some(&name), out);
            }
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        visit_node(child, source, lines, depth, container, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_code::navigation::enclosing_symbol_chain;

    #[test]
    fn extracts_rust_structs_impl_methods_and_functions() {
        let code = r#"
pub struct Engine {
    count: usize,
}

impl Engine {
    pub fn start(&self) {}
    fn stop(&mut self) {}
}

pub fn helper() {}
"#;
        let symbols = extract_tree_sitter_outline("rust", code);
        let names: Vec<(&str, usize)> =
            symbols.iter().map(|s| (s.name.as_str(), s.depth)).collect();
        assert_eq!(
            names,
            vec![
                ("Engine", 0),
                ("impl Engine", 0),
                ("start", 1),
                ("stop", 1),
                ("helper", 0),
            ]
        );
        let chain = enclosing_symbol_chain(&symbols, 6, 12);
        let chain_names: Vec<&str> = chain.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(chain_names, vec!["impl Engine", "start"]);
    }

    #[test]
    fn extracts_python_classes_and_methods() {
        let code = r#"
class Service:
    def run(self):
        return 1

def main():
    pass
"#;
        let symbols = extract_tree_sitter_outline("python", code);
        let names: Vec<(&str, usize)> =
            symbols.iter().map(|s| (s.name.as_str(), s.depth)).collect();
        assert_eq!(names, vec![("Service", 0), ("run", 1), ("main", 0)]);
        assert_eq!(symbols[1].container_name.as_deref(), Some("Service"));
    }

    #[test]
    fn extracts_typescript_classes_interfaces_and_functions() {
        let code = r#"
interface Config {
    host: string;
}

class Client {
    connect() {}
}

export function createClient(): Client {
    return new Client();
}
"#;
        let symbols = extract_tree_sitter_outline("typescript", code);
        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"Config"), "names={names:?}");
        assert!(names.contains(&"Client"), "names={names:?}");
        assert!(names.contains(&"connect"), "names={names:?}");
        assert!(names.contains(&"createClient"), "names={names:?}");
    }

    #[test]
    fn extracts_markdown_headings_as_nested_symbols() {
        let md = "# Title\n\nIntro\n\n## Section A\nBody A\n\n### Sub A1\nSub body\n\n## Section B\nBody B\n";
        let symbols = extract_tree_sitter_outline("markdown", md);
        let names: Vec<(&str, usize)> =
            symbols.iter().map(|s| (s.name.as_str(), s.depth)).collect();
        assert_eq!(
            names,
            vec![
                ("Title", 0),
                ("Section A", 1),
                ("Sub A1", 2),
                ("Section B", 1),
            ]
        );
        // Line 7 is "Sub body", inside Title > Section A > Sub A1.
        let chain = enclosing_symbol_chain(&symbols, 8, 0);
        let chain_names: Vec<&str> = chain.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(chain_names, vec!["Title", "Section A", "Sub A1"]);
    }

    #[test]
    fn returns_empty_for_unknown_language() {
        assert!(extract_tree_sitter_outline("not_a_real_lang", "fn x() {}").is_empty());
    }
}
