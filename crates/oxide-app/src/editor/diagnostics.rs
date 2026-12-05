//! Diagnostic sorting, filtering, formatting, line decorations, navigation,
//! and debounced local tree-sitter syntax diagnostics fallback.

use std::collections::BTreeMap;

use gpui_kit::Hsla;
use gpui_kit::component::highlighter::LanguageRegistry;
use gpui_kit::component::input::{
    GutterDecoration, OverviewRulerDecoration, OverviewRulerLane, Position as EditorPosition, Rope,
    RopeExt as _,
};
use lsp_types::{Diagnostic, DiagnosticSeverity as LspSeverity, NumberOrString, Position, Range};

use super::lsp::FileDiagnostic;

/// Maximum number of local tree-sitter syntax diagnostics emitted for a single buffer.
const MAX_SYNTAX_DIAGNOSTICS: usize = 100;

/// Severity filter for the Problems drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProblemsSeverityFilter {
    #[default]
    All,
    Errors,
    Warnings,
    Info,
}

/// Scope filter for the Problems drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProblemsScopeFilter {
    #[default]
    AllFiles,
    CurrentFile,
}

/// Returns a sort rank for LSP diagnostic severity (lower = more severe).
pub fn severity_rank(severity: Option<LspSeverity>) -> u8 {
    match severity {
        Some(LspSeverity::ERROR) => 0,
        Some(LspSeverity::WARNING) => 1,
        Some(LspSeverity::INFORMATION) => 2,
        Some(LspSeverity::HINT) => 3,
        _ => 4,
    }
}

/// Sorts diagnostics by severity (Error > Warning > Info > Hint), then file path,
/// then start position, then message.
pub fn sort_file_diagnostics(diags: &mut [FileDiagnostic]) {
    diags.sort_by(|a, b| {
        severity_rank(a.diagnostic.severity)
            .cmp(&severity_rank(b.diagnostic.severity))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| {
                a.diagnostic
                    .range
                    .start
                    .line
                    .cmp(&b.diagnostic.range.start.line)
            })
            .then_with(|| {
                a.diagnostic
                    .range
                    .start
                    .character
                    .cmp(&b.diagnostic.range.start.character)
            })
            .then_with(|| a.diagnostic.message.cmp(&b.diagnostic.message))
    });
}

/// Filters diagnostics by severity and scope (`AllFiles` or `CurrentFile`).
pub fn filter_file_diagnostics(
    diags: &[FileDiagnostic],
    severity: ProblemsSeverityFilter,
    scope: ProblemsScopeFilter,
    active_path: Option<&str>,
) -> Vec<FileDiagnostic> {
    diags
        .iter()
        .filter(|item| match scope {
            ProblemsScopeFilter::AllFiles => true,
            ProblemsScopeFilter::CurrentFile => active_path == Some(item.path.as_str()),
        })
        .filter(|item| match severity {
            ProblemsSeverityFilter::All => true,
            ProblemsSeverityFilter::Errors => item.diagnostic.severity == Some(LspSeverity::ERROR),
            ProblemsSeverityFilter::Warnings => {
                item.diagnostic.severity == Some(LspSeverity::WARNING)
            }
            ProblemsSeverityFilter::Info => matches!(
                item.diagnostic.severity,
                Some(LspSeverity::INFORMATION) | Some(LspSeverity::HINT)
            ),
        })
        .cloned()
        .collect()
}

/// Formats `source` and `code` metadata (e.g. `rustc(E0308)`).
pub fn format_diagnostic_metadata(diag: &Diagnostic) -> Option<String> {
    let source = diag
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let code = diag
        .code
        .as_ref()
        .map(|c| match c {
            NumberOrString::Number(n) => n.to_string(),
            NumberOrString::String(s) => s.trim().to_string(),
        })
        .filter(|s| !s.is_empty());

    match (source, code) {
        (Some(src), Some(code)) => Some(format!("{src}({code})")),
        (Some(src), None) => Some(src.to_string()),
        (None, Some(code)) => Some(code),
        (None, None) => None,
    }
}

/// Formats a diagnostic message for the editor hover popover, including `source` and `code`
/// when present.
pub fn format_hover_diagnostic_message(diag: &Diagnostic) -> String {
    match format_diagnostic_metadata(diag) {
        Some(meta) => format!("{}\n\n`{meta}`", diag.message),
        None => diag.message.clone(),
    }
}

/// Builds per-line gutter and overview-ruler decorations colored by the highest severity
/// on each line (`Error > Warning > Info/Hint`).
pub fn build_line_decorations(
    diags: &[Diagnostic],
    rope: &Rope,
    color_for_severity: impl Fn(LspSeverity) -> Hsla,
) -> (Vec<GutterDecoration>, Vec<OverviewRulerDecoration>) {
    let mut per_line: BTreeMap<u32, LspSeverity> = BTreeMap::new();
    for diag in diags {
        let line = diag.range.start.line;
        let sev = diag.severity.unwrap_or(LspSeverity::INFORMATION);
        per_line
            .entry(line)
            .and_modify(|existing| {
                if severity_rank(Some(sev)) < severity_rank(Some(*existing)) {
                    *existing = sev;
                }
            })
            .or_insert(sev);
    }

    let line_count = rope.lines_len();
    let mut gutter = Vec::with_capacity(per_line.len());
    let mut overview = Vec::with_capacity(per_line.len());

    for (line, sev) in per_line {
        if line_count == 0 {
            continue;
        }
        let row = (line as usize).min(line_count.saturating_sub(1));
        let start = rope.line_start_offset(row);
        let end = rope.line_end_offset(row).max(start);
        let range = start..end;
        let color = color_for_severity(sev);

        gutter.push(
            GutterDecoration::new(range.clone())
                .with_color(color)
                .with_folded_color(color),
        );
        overview.push(
            OverviewRulerDecoration::new(range)
                .with_lane(OverviewRulerLane::Right)
                .with_color(color),
        );
    }

    (gutter, overview)
}

/// Returns the next (or previous) diagnostic start position in the active file relative to `cursor`,
/// wrapping around at the ends of the file.
pub fn next_problem_target(
    diags: &[Diagnostic],
    cursor: EditorPosition,
    forward: bool,
) -> Option<EditorPosition> {
    if diags.is_empty() {
        return None;
    }

    let mut positions: Vec<(u32, u32)> = diags
        .iter()
        .map(|d| (d.range.start.line, d.range.start.character))
        .collect();
    positions.sort_unstable();
    positions.dedup();

    let cur = (cursor.line, cursor.character);
    let target = if forward {
        positions
            .iter()
            .copied()
            .find(|&pos| pos > cur)
            .unwrap_or(positions[0])
    } else {
        positions
            .iter()
            .copied()
            .rfind(|&pos| pos < cur)
            .unwrap_or(positions[positions.len() - 1])
    };

    Some(EditorPosition::new(target.0, target.1))
}

/// Runs a local tree-sitter syntax parse over `text` for `language` and returns `ERROR` and
/// `MISSING` nodes as LSP diagnostics.
pub fn syntax_diagnostics_for_text(language: &str, text: &str) -> Vec<Diagnostic> {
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

    let root = tree.root_node();
    if !root.has_error() {
        return Vec::new();
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut stack = vec![root];

    while let Some(node) = stack.pop() {
        if out.len() >= MAX_SYNTAX_DIAGNOSTICS {
            break;
        }
        if node.is_error() {
            let start = ts_point_to_lsp_position(node.start_position(), &lines);
            let mut end = ts_point_to_lsp_position(node.end_position(), &lines);
            if start == end {
                end.character = end.character.saturating_add(1);
            }
            out.push(Diagnostic {
                range: Range::new(start, end),
                severity: Some(LspSeverity::ERROR),
                code: Some(NumberOrString::String("syntax".to_string())),
                source: Some("tree-sitter".to_string()),
                message: "Syntax error".to_string(),
                ..Default::default()
            });
            continue;
        }
        if node.is_missing() {
            let start = ts_point_to_lsp_position(node.start_position(), &lines);
            let mut end = ts_point_to_lsp_position(node.end_position(), &lines);
            if start == end {
                end.character = end.character.saturating_add(1);
            }
            out.push(Diagnostic {
                range: Range::new(start, end),
                severity: Some(LspSeverity::ERROR),
                code: Some(NumberOrString::String("missing".to_string())),
                source: Some("tree-sitter".to_string()),
                message: format!("Syntax error: missing {}", node.kind()),
                ..Default::default()
            });
            continue;
        }
        if node.has_error() {
            // Push children in reverse order so the stack pops them in source order.
            let count = node.child_count();
            for i in (0..count).rev() {
                if let Some(child) = node.child(i as u32)
                    && child.has_error()
                {
                    stack.push(child);
                }
            }
        }
    }

    out
}

fn ts_point_to_lsp_position(point: tree_sitter::Point, lines: &[&str]) -> Position {
    let line_str = lines.get(point.row).copied().unwrap_or("");
    let byte_col = point.column.min(line_str.len());
    // Clamp to a valid UTF-8 char boundary.
    let mut safe_col = byte_col;
    while safe_col > 0 && !line_str.is_char_boundary(safe_col) {
        safe_col -= 1;
    }
    let utf16_col: usize = line_str[..safe_col].chars().map(char::len_utf16).sum();
    Position::new(point.row as u32, utf16_col as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_diag(
        path: &str,
        line: u32,
        col: u32,
        sev: LspSeverity,
        msg: &str,
        source: Option<&str>,
        code: Option<&str>,
    ) -> FileDiagnostic {
        FileDiagnostic {
            path: path.to_string(),
            diagnostic: Diagnostic {
                range: Range::new(Position::new(line, col), Position::new(line, col + 1)),
                severity: Some(sev),
                source: source.map(str::to_string),
                code: code.map(|c| NumberOrString::String(c.to_string())),
                message: msg.to_string(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn sort_orders_by_severity_then_file_then_line() {
        let mut items = vec![
            make_diag("b.rs", 1, 0, LspSeverity::WARNING, "w1", None, None),
            make_diag("b.rs", 10, 0, LspSeverity::ERROR, "e2", None, None),
            make_diag("a.rs", 5, 0, LspSeverity::ERROR, "e1", None, None),
            make_diag("a.rs", 2, 0, LspSeverity::HINT, "h1", None, None),
        ];
        sort_file_diagnostics(&mut items);
        let msgs: Vec<&str> = items
            .iter()
            .map(|i| i.diagnostic.message.as_str())
            .collect();
        assert_eq!(msgs, vec!["e1", "e2", "w1", "h1"]);
    }

    #[test]
    fn filter_respects_severity_and_scope() {
        let items = vec![
            make_diag("a.rs", 0, 0, LspSeverity::ERROR, "e_a", None, None),
            make_diag("a.rs", 1, 0, LspSeverity::WARNING, "w_a", None, None),
            make_diag("a.rs", 2, 0, LspSeverity::INFORMATION, "i_a", None, None),
            make_diag("b.rs", 0, 0, LspSeverity::ERROR, "e_b", None, None),
            make_diag("b.rs", 1, 0, LspSeverity::HINT, "h_b", None, None),
        ];

        let only_errors = filter_file_diagnostics(
            &items,
            ProblemsSeverityFilter::Errors,
            ProblemsScopeFilter::AllFiles,
            Some("a.rs"),
        );
        assert_eq!(only_errors.len(), 2);

        let current_warnings = filter_file_diagnostics(
            &items,
            ProblemsSeverityFilter::Warnings,
            ProblemsScopeFilter::CurrentFile,
            Some("a.rs"),
        );
        assert_eq!(current_warnings.len(), 1);
        assert_eq!(current_warnings[0].diagnostic.message, "w_a");

        let only_info = filter_file_diagnostics(
            &items,
            ProblemsSeverityFilter::Info,
            ProblemsScopeFilter::AllFiles,
            Some("a.rs"),
        );
        let info_msgs: Vec<_> = only_info
            .iter()
            .map(|d| d.diagnostic.message.as_str())
            .collect();
        assert_eq!(info_msgs, vec!["i_a", "h_b"]);
    }

    #[test]
    fn formats_metadata_and_hover_message() {
        let d = make_diag(
            "a.rs",
            0,
            0,
            LspSeverity::ERROR,
            "mismatched types",
            Some("rustc"),
            Some("E0308"),
        );
        assert_eq!(
            format_diagnostic_metadata(&d.diagnostic).as_deref(),
            Some("rustc(E0308)")
        );
        assert_eq!(
            format_hover_diagnostic_message(&d.diagnostic),
            "mismatched types\n\n`rustc(E0308)`"
        );
    }

    #[test]
    fn line_decorations_pick_highest_severity_per_line() {
        let rope = Rope::from("line 0\nline 1\nline 2\n");
        let diags = vec![
            make_diag("a.rs", 1, 0, LspSeverity::WARNING, "w", None, None).diagnostic,
            make_diag("a.rs", 1, 2, LspSeverity::ERROR, "e", None, None).diagnostic,
            make_diag("a.rs", 2, 0, LspSeverity::WARNING, "w2", None, None).diagnostic,
        ];
        let red = gpui_kit::hsla(0.0, 1.0, 0.5, 1.0);
        let yellow = gpui_kit::hsla(0.15, 1.0, 0.5, 1.0);
        let blue = gpui_kit::hsla(0.6, 1.0, 0.5, 1.0);
        let (gutter, overview) = build_line_decorations(&diags, &rope, |sev| match sev {
            LspSeverity::ERROR => red,
            LspSeverity::WARNING => yellow,
            _ => blue,
        });
        assert_eq!(gutter.len(), 2);
        assert_eq!(overview.len(), 2);
        assert_eq!(gutter[0].color(), Some(red));
        assert_eq!(gutter[1].color(), Some(yellow));
        assert_eq!(overview[0].lane(), OverviewRulerLane::Right);
    }

    #[test]
    fn next_and_prev_problem_wrap_around() {
        let diags = vec![
            make_diag("a.rs", 2, 4, LspSeverity::ERROR, "d1", None, None).diagnostic,
            make_diag("a.rs", 5, 1, LspSeverity::WARNING, "d2", None, None).diagnostic,
        ];
        assert_eq!(
            next_problem_target(&diags, EditorPosition::new(0, 0), true),
            Some(EditorPosition::new(2, 4))
        );
        assert_eq!(
            next_problem_target(&diags, EditorPosition::new(2, 4), true),
            Some(EditorPosition::new(5, 1))
        );
        assert_eq!(
            next_problem_target(&diags, EditorPosition::new(5, 1), true),
            Some(EditorPosition::new(2, 4))
        );
        assert_eq!(
            next_problem_target(&diags, EditorPosition::new(2, 4), false),
            Some(EditorPosition::new(5, 1))
        );
    }

    #[test]
    fn syntax_diagnostics_detects_malformed_json_and_rust() {
        let bad_json = r#"{"a": }"#;
        let json_diags = syntax_diagnostics_for_text("json", bad_json);
        assert!(
            !json_diags.is_empty(),
            "expected syntax diagnostic for malformed JSON"
        );
        assert_eq!(json_diags[0].source.as_deref(), Some("tree-sitter"));

        let good_json = r#"{"a": 1}"#;
        assert!(syntax_diagnostics_for_text("json", good_json).is_empty());

        let bad_rust = "fn main( { let x = ; }";
        let rust_diags = syntax_diagnostics_for_text("rust", bad_rust);
        assert!(
            !rust_diags.is_empty(),
            "expected syntax diagnostic for malformed Rust"
        );

        let good_rust = "fn main() { let x = 1; }";
        assert!(syntax_diagnostics_for_text("rust", good_rust).is_empty());
    }

    #[test]
    fn syntax_diagnostics_converts_utf8_bytes_to_utf16_columns() {
        // '🦀' is 4 UTF-8 bytes and 2 UTF-16 code units.
        let bad_json = "{\"🦀\": }";
        let diags = syntax_diagnostics_for_text("json", bad_json);
        assert!(!diags.is_empty());
        // The error starts at '}' which is after `{"🦀": ` -> UTF-16 length 7, not UTF-8 byte 9.
        assert!(diags[0].range.start.character < 9);
    }
}
