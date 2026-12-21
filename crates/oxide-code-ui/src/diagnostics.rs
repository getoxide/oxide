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
use oxide_code::lsp::{LanguageServerStatus, sort_diagnostics_by_span};

use super::lsp::FileDiagnostic;

/// Maximum number of local tree-sitter syntax diagnostics emitted for a single buffer.
const MAX_SYNTAX_DIAGNOSTICS: usize = 100;

/// Maximum width (in UTF-16 code units) of a single-line tree-sitter `ERROR` span before
/// clamping to the offending token.
const MAX_SINGLE_LINE_ERROR_CHARS: u32 = 40;

/// Delay before showing a diagnostic hover popover after the pointer pauses on a span.
pub const DIAGNOSTIC_HOVER_DEBOUNCE_MS: u64 = 300;

/// Calm idle pause before emitting local tree-sitter syntax fallback diagnostics.
pub const SYNTAX_DIAG_DEBOUNCE_MS: u64 = 900;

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

/// Formats all overlapping diagnostics ordered by severity (most severe first), with
/// `source(code)` metadata for each item.
pub fn format_overlapping_hover_message(diags: &[&Diagnostic]) -> String {
    let mut ordered: Vec<&Diagnostic> = diags.to_vec();
    ordered.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then_with(|| {
                (a.range.start.line, a.range.start.character)
                    .cmp(&(b.range.start.line, b.range.start.character))
            })
            .then_with(|| {
                (a.range.end.line, a.range.end.character)
                    .cmp(&(b.range.end.line, b.range.end.character))
            })
            .then_with(|| a.message.cmp(&b.message))
    });
    ordered
        .into_iter()
        .map(format_hover_diagnostic_message)
        .collect::<Vec<_>>()
        .join("\n\n---\n\n")
}

/// Clamps an LSP `Position` to a valid line and UTF-16 column inside `rope`.
fn clamp_position_to_rope(pos: Position, rope: &Rope) -> Position {
    let line_count = rope.lines_len();
    if line_count == 0 {
        return Position::new(0, 0);
    }
    let line = (pos.line as usize).min(line_count - 1);
    let line_slice = rope.slice_line(line);
    let utf16_len: u32 = line_slice
        .chars()
        .take_while(|&ch| ch != '\n' && ch != '\r')
        .map(|ch| ch.len_utf16() as u32)
        .sum();
    Position::new(line as u32, pos.character.min(utf16_len))
}

/// Normalizes and clamps a diagnostic range to valid bounds inside `rope` (`start <= end`).
pub fn clamp_diagnostic_range(range: Range, rope: &Rope) -> Range {
    let mut start = clamp_position_to_rope(range.start, rope);
    let mut end = clamp_position_to_rope(range.end, rope);
    if (end.line, end.character) < (start.line, start.character) {
        std::mem::swap(&mut start, &mut end);
    }
    Range::new(start, end)
}

/// Clamps and sorts diagnostics deterministically by `(start, end, severity, message)` so the
/// editor's `DiagnosticSet` always receives ordered, valid spans.
pub fn normalize_diagnostics_for_editor(diags: &[Diagnostic], rope: &Rope) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = diags
        .iter()
        .cloned()
        .map(|mut d| {
            d.range = clamp_diagnostic_range(d.range, rope);
            d
        })
        .collect();
    sort_diagnostics_by_span(&mut out);
    out
}

/// Returns the clamped byte range of `diag` inside `rope`.
pub fn diagnostic_byte_range(diag: &Diagnostic, rope: &Rope) -> std::ops::Range<usize> {
    let clamped = clamp_diagnostic_range(diag.range, rope);
    let start = rope.position_to_offset(&clamped.start).min(rope.len());
    let end = rope.position_to_offset(&clamped.end).min(rope.len());
    if end < start { end..start } else { start..end }
}

/// Returns all diagnostics whose byte span strictly covers `offset`, ordered by severity
/// (most severe first), then span start, span end, and message.
pub fn overlapping_diagnostics_at_offset<'a>(
    diags: &'a [Diagnostic],
    rope: &Rope,
    offset: usize,
) -> Vec<&'a Diagnostic> {
    let mut hits: Vec<&Diagnostic> = diags
        .iter()
        .filter(|diag| {
            let range = diagnostic_byte_range(diag, rope);
            if range.start == range.end {
                offset == range.start
            } else {
                offset >= range.start && offset < range.end
            }
        })
        .collect();
    hits.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then_with(|| {
                (a.range.start.line, a.range.start.character)
                    .cmp(&(b.range.start.line, b.range.start.character))
            })
            .then_with(|| {
                (a.range.end.line, a.range.end.character)
                    .cmp(&(b.range.end.line, b.range.end.character))
            })
            .then_with(|| a.message.cmp(&b.message))
    });
    hits
}

/// Whether local tree-sitter syntax fallback diagnostics should be suppressed for a tab.
///
/// Fallback diagnostics stay silent while a language server for the file's language is
/// `Connecting` or `Ready`, or whenever LSP diagnostics are already present for the file.
pub fn should_suppress_syntax_fallback(
    binary: bool,
    truncated: bool,
    loading: bool,
    trusted: bool,
    server_status: Option<&LanguageServerStatus>,
    has_lsp_diagnostics: bool,
) -> bool {
    if binary || truncated || loading {
        return true;
    }
    if !trusted {
        return false;
    }
    if has_lsp_diagnostics {
        return true;
    }
    matches!(
        server_status,
        Some(LanguageServerStatus::Connecting | LanguageServerStatus::Ready)
    )
}

/// Clamps overly broad tree-sitter `ERROR` spans to the offending line or leading token.
pub fn clamp_syntax_error_range(start: Position, end: Position, lines: &[&str]) -> Range {
    let mut clamped_end = end;
    let is_multiline = end.line > start.line;
    let is_too_wide = !is_multiline
        && end.character.saturating_sub(start.character) > MAX_SINGLE_LINE_ERROR_CHARS;

    if is_multiline || is_too_wide {
        let line_str = lines.get(start.line as usize).copied().unwrap_or("");
        let line_utf16_len: u32 = line_str
            .trim_end_matches('\r')
            .chars()
            .map(|ch| ch.len_utf16() as u32)
            .sum();

        // Advance past `start.character` (in UTF-16) to capture only the offending token.
        let mut utf16_pos: u32 = 0;
        let mut token_end: Option<u32> = None;
        let mut in_token = false;
        for ch in line_str.trim_end_matches('\r').chars() {
            let ch_len = ch.len_utf16() as u32;
            let next_pos = utf16_pos.saturating_add(ch_len);
            if next_pos <= start.character {
                utf16_pos = next_pos;
                continue;
            }
            if !in_token {
                in_token = !ch.is_whitespace();
                if !in_token {
                    // Start sits on whitespace: highlight to the end of the next non-space token
                    // or keep a single character.
                    token_end = Some(next_pos);
                    break;
                }
            } else if ch.is_whitespace() || matches!(ch, ';' | ',' | ')' | ']' | '}') {
                token_end = Some(utf16_pos);
                break;
            }
            utf16_pos = next_pos;
            if utf16_pos.saturating_sub(start.character) >= MAX_SINGLE_LINE_ERROR_CHARS {
                token_end = Some(utf16_pos);
                break;
            }
        }

        let target_col = token_end.unwrap_or_else(|| {
            line_utf16_len.min(start.character.saturating_add(MAX_SINGLE_LINE_ERROR_CHARS))
        });
        clamped_end = Position::new(
            start.line,
            target_col.max(start.character.saturating_add(1)),
        );
    } else if start == end {
        clamped_end.character = clamped_end.character.saturating_add(1);
    }

    Range::new(start, clamped_end)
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
            let raw_end = ts_point_to_lsp_position(node.end_position(), &lines);
            let range = clamp_syntax_error_range(start, raw_end, &lines);
            out.push(Diagnostic {
                range,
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
                if let Some(child) = node.child(i)
                    && child.has_error()
                {
                    stack.push(child);
                }
            }
        }
    }

    sort_diagnostics_by_span(&mut out);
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

    #[test]
    fn normalize_diagnostics_clamps_and_sorts_out_of_order_spans() {
        let rope = Rope::from("let x = 1;\nlet y = 2;\n");
        let mut raw = vec![
            Diagnostic {
                range: Range::new(Position::new(9, 99), Position::new(10, 5)),
                severity: Some(LspSeverity::WARNING),
                message: "clamped-eof".to_string(),
                ..Default::default()
            },
            Diagnostic {
                range: Range::new(Position::new(0, 8), Position::new(0, 4)),
                severity: Some(LspSeverity::ERROR),
                message: "reversed".to_string(),
                ..Default::default()
            },
        ];
        let normalized = normalize_diagnostics_for_editor(&raw, &rope);
        raw.clear();
        assert_eq!(normalized[0].message, "reversed");
        assert_eq!(normalized[0].range.start, Position::new(0, 4));
        assert_eq!(normalized[0].range.end, Position::new(0, 8));
        assert_eq!(normalized[1].message, "clamped-eof");
        // The rope ends with a trailing newline, so `lines_len()` is 3 (lines 0, 1, 2).
        assert_eq!(normalized[1].range.start.line, 2);
    }

    #[test]
    fn overlapping_diagnostics_return_all_sorted_by_severity() {
        let rope = Rope::from("let foo = bar + baz;\n");
        let diags = vec![
            Diagnostic {
                range: Range::new(Position::new(0, 4), Position::new(0, 13)),
                severity: Some(LspSeverity::WARNING),
                source: Some("clippy".to_string()),
                code: Some(NumberOrString::String("W1".to_string())),
                message: "warn msg".to_string(),
                ..Default::default()
            },
            Diagnostic {
                range: Range::new(Position::new(0, 4), Position::new(0, 7)),
                severity: Some(LspSeverity::ERROR),
                source: Some("rustc".to_string()),
                code: Some(NumberOrString::String("E0308".to_string())),
                message: "err msg".to_string(),
                ..Default::default()
            },
        ];
        let hits = overlapping_diagnostics_at_offset(&diags, &rope, 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].message, "err msg");
        assert_eq!(hits[1].message, "warn msg");

        let formatted = format_overlapping_hover_message(&hits);
        assert!(formatted.contains("err msg\n\n`rustc(E0308)`"));
        assert!(formatted.contains("warn msg\n\n`clippy(W1)`"));
        assert!(formatted.find("err msg").unwrap() < formatted.find("warn msg").unwrap());

        // Offset past the span returns empty.
        assert!(overlapping_diagnostics_at_offset(&diags, &rope, 18).is_empty());
    }

    #[test]
    fn suppress_syntax_fallback_during_connecting_and_ready() {
        assert!(should_suppress_syntax_fallback(
            false,
            false,
            false,
            true,
            Some(&LanguageServerStatus::Connecting),
            false
        ));
        assert!(should_suppress_syntax_fallback(
            false,
            false,
            false,
            true,
            Some(&LanguageServerStatus::Ready),
            false
        ));
        assert!(!should_suppress_syntax_fallback(
            false,
            false,
            false,
            true,
            Some(&LanguageServerStatus::Stopped),
            false
        ));
        assert!(!should_suppress_syntax_fallback(
            false,
            false,
            false,
            false,
            Some(&LanguageServerStatus::Connecting),
            false
        ));
    }

    #[test]
    fn clamp_syntax_error_range_limits_multiline_and_sprawling_nodes() {
        let lines = vec!["fn main() { let broken = ; }", "let next = 2;"];
        let multi = clamp_syntax_error_range(Position::new(0, 16), Position::new(1, 13), &lines);
        assert_eq!(multi.start, Position::new(0, 16));
        assert_eq!(multi.end.line, 0);
        assert_eq!(multi.end.character, 22); // "broken"

        let long_line = vec!["abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz"];
        let wide = clamp_syntax_error_range(Position::new(0, 0), Position::new(0, 62), &long_line);
        assert_eq!(wide.end.line, 0);
        assert!(wide.end.character <= MAX_SINGLE_LINE_ERROR_CHARS);
    }
}
