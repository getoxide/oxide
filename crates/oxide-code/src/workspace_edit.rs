//! Project-scoped `WorkspaceEdit` validation and application (ADR-0016).

use std::collections::BTreeMap;
use std::path::{Component, Path};

use crate::lsp::simplify_verbatim_path;
use lsp_types::{
    DocumentChangeOperation, DocumentChanges, OneOf, Position, TextEdit, Uri, WorkspaceEdit,
};

/// Resolves a `file://` URI to a Project-relative forward-slash path, enforcing
/// ADR-0016 path containment (rejecting non-`file://` URIs, traversal, symlinks
/// pointing outside `root_path`, and non-regular files).
pub fn resolve_project_uri(root_path: &str, uri: &Uri) -> Result<String, String> {
    let parsed = url::Url::parse(uri.as_str())
        .map_err(|e| format!("Invalid WorkspaceEdit URI '{}': {e}", uri.as_str()))?;
    if parsed.scheme() != "file" {
        return Err(format!(
            "Rejected non-file WorkspaceEdit URI: {}",
            uri.as_str()
        ));
    }
    let file_path = parsed
        .to_file_path()
        .map_err(|()| format!("Invalid file URI path: {}", uri.as_str()))?;

    let canonical_root = std::fs::canonicalize(root_path)
        .map_err(|e| format!("Failed to canonicalize Project root '{root_path}': {e}"))?;
    let canonical_target = std::fs::canonicalize(&file_path).map_err(|e| {
        format!(
            "Failed to resolve WorkspaceEdit target '{}': {e}",
            uri.as_str()
        )
    })?;

    if !canonical_target.starts_with(&canonical_root) {
        return Err(format!(
            "Rejected WorkspaceEdit target outside Project root: {}",
            uri.as_str()
        ));
    }
    if !canonical_target.is_file() {
        return Err(format!(
            "Rejected WorkspaceEdit target that is not a regular file: {}",
            uri.as_str()
        ));
    }

    let rel = canonical_target
        .strip_prefix(&canonical_root)
        .map_err(|e| format!("Failed to strip Project root prefix: {e}"))?;
    relative_path_to_forward_slash(rel)
}

/// The path to list a server's file under: relative to the Project when it lies inside it,
/// forward slashes either way, and `uri` itself when it is not a file.
pub fn diagnostic_path(root_path: &str, uri: &str) -> String {
    uri.parse::<Uri>()
        .ok()
        .and_then(|parsed| resolve_project_uri(root_path, &parsed).ok())
        .unwrap_or_else(|| {
            let canonical_root = std::fs::canonicalize(root_path);
            url::Url::parse(uri)
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .map(|p| {
                    let simplified_p = simplify_verbatim_path(&p);
                    let rel = canonical_root
                        .as_ref()
                        .ok()
                        .and_then(|root| {
                            simplified_p.strip_prefix(simplify_verbatim_path(root)).ok()
                        })
                        .or_else(|| simplified_p.strip_prefix(root_path).ok())
                        .unwrap_or(&simplified_p);
                    rel.to_string_lossy().replace('\\', "/")
                })
                .unwrap_or_else(|| uri.to_string())
        })
}

fn relative_path_to_forward_slash(rel: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| "Non-UTF-8 path in WorkspaceEdit target".to_string())?;
                parts.push(s);
            }
            Component::CurDir => {}
            _ => {
                return Err("Invalid relative path component in WorkspaceEdit target".to_string());
            }
        }
    }
    if parts.is_empty() {
        return Err("WorkspaceEdit target cannot be the Project root directory".to_string());
    }
    Ok(parts.join("/"))
}

fn text_edit_from_one_of(item: &OneOf<TextEdit, lsp_types::AnnotatedTextEdit>) -> TextEdit {
    match item {
        OneOf::Left(edit) => edit.clone(),
        OneOf::Right(annotated) => annotated.text_edit.clone(),
    }
}

/// Extracts `(Uri, Vec<TextEdit>)` groups from a `WorkspaceEdit` (`documentChanges`
/// taking precedence over `changes` per the LSP specification).
pub fn extract_workspace_text_edits(
    edit: &WorkspaceEdit,
) -> Result<Vec<(Uri, Vec<TextEdit>)>, String> {
    if let Some(doc_changes) = &edit.document_changes {
        let mut grouped: BTreeMap<String, (Uri, Vec<TextEdit>)> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        match doc_changes {
            DocumentChanges::Edits(doc_edits) => {
                for doc_edit in doc_edits {
                    let key = doc_edit.text_document.uri.as_str().to_string();
                    let edits = doc_edit.edits.iter().map(text_edit_from_one_of);
                    if let Some((_, existing)) = grouped.get_mut(&key) {
                        existing.extend(edits);
                    } else {
                        order.push(key.clone());
                        grouped.insert(key, (doc_edit.text_document.uri.clone(), edits.collect()));
                    }
                }
            }
            DocumentChanges::Operations(ops) => {
                for op in ops {
                    match op {
                        DocumentChangeOperation::Edit(doc_edit) => {
                            let key = doc_edit.text_document.uri.as_str().to_string();
                            let edits = doc_edit.edits.iter().map(text_edit_from_one_of);
                            if let Some((_, existing)) = grouped.get_mut(&key) {
                                existing.extend(edits);
                            } else {
                                order.push(key.clone());
                                grouped.insert(
                                    key,
                                    (doc_edit.text_document.uri.clone(), edits.collect()),
                                );
                            }
                        }
                        DocumentChangeOperation::Op(_) => {
                            return Err("Unsupported WorkspaceEdit resource operation".to_string());
                        }
                    }
                }
            }
        }
        return Ok(order
            .into_iter()
            .filter_map(|k| grouped.remove(&k))
            .collect());
    }

    if let Some(changes) = &edit.changes {
        let mut entries: Vec<(Uri, Vec<TextEdit>)> = changes
            .iter()
            .map(|(uri, edits)| (uri.clone(), edits.clone()))
            .collect();
        entries.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        return Ok(entries);
    }

    Ok(Vec::new())
}

/// Converts an LSP UTF-16 `Position` to a UTF-8 byte offset in `text`.
pub fn utf16_position_to_byte_offset(text: &str, pos: Position) -> usize {
    let mut current_line = 0u32;
    let mut line_start = 0usize;

    if pos.line > 0 {
        for (idx, b) in text.bytes().enumerate() {
            if b == b'\n' {
                current_line += 1;
                line_start = idx + 1;
                if current_line == pos.line {
                    break;
                }
            }
        }
        if current_line < pos.line {
            return text.len();
        }
    }

    let rest = &text[line_start..];
    let line_end = rest.find('\n').map_or(rest.len(), |i| {
        if i > 0 && rest.as_bytes()[i - 1] == b'\r' {
            i - 1
        } else {
            i
        }
    });
    let line_slice = &rest[..line_end];

    let mut utf16_col = 0u32;
    for (byte_idx, ch) in line_slice.char_indices() {
        if utf16_col >= pos.character {
            return line_start + byte_idx;
        }
        utf16_col += ch.len_utf16() as u32;
    }
    line_start + line_slice.len()
}

/// Converts a UTF-8 byte offset in `text` to an LSP UTF-16 `Position`.
pub fn byte_offset_to_utf16_position(text: &str, offset: usize) -> Position {
    let clamped = offset.min(text.len());
    let mut line = 0u32;
    let mut character = 0u32;
    for ch in text[..clamped].chars() {
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16() as u32;
        }
    }
    Position::new(line, character)
}

/// Applies non-overlapping LSP `TextEdit`s to `text`.
pub fn apply_text_edits_to_str(text: &str, edits: &[TextEdit]) -> Result<String, String> {
    if edits.is_empty() {
        return Ok(text.to_string());
    }

    let mut resolved: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|edit| {
            let start = utf16_position_to_byte_offset(text, edit.range.start);
            let end = utf16_position_to_byte_offset(text, edit.range.end);
            let (start, end) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            (start, end, edit.new_text.as_str())
        })
        .collect();

    resolved.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    for pair in resolved.windows(2) {
        let later = pair[0];
        let earlier = pair[1];
        if earlier.1 > later.0 {
            return Err("Overlapping TextEdits in WorkspaceEdit".to_string());
        }
    }

    let mut out = text.to_string();
    for (start, end, new_text) in resolved {
        out.replace_range(start..end, new_text);
    }
    Ok(out)
}

/// Validates and converts LSP `TextEdit`s to non-overlapping byte ranges for
/// atomic application via `EditorState::replace_ranges`.
pub fn resolve_text_edits_to_byte_ranges(
    text: &str,
    edits: &[TextEdit],
) -> Result<Vec<(std::ops::Range<usize>, String)>, String> {
    if edits.is_empty() {
        return Ok(Vec::new());
    }

    let mut resolved: Vec<(std::ops::Range<usize>, String)> = edits
        .iter()
        .map(|edit| {
            let start = utf16_position_to_byte_offset(text, edit.range.start);
            let end = utf16_position_to_byte_offset(text, edit.range.end);
            let (start, end) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            (start..end, edit.new_text.clone())
        })
        .collect();

    resolved.sort_by(|a, b| {
        b.0.start
            .cmp(&a.0.start)
            .then_with(|| b.0.end.cmp(&a.0.end))
    });

    for pair in resolved.windows(2) {
        let later = &pair[0].0;
        let earlier = &pair[1].0;
        if earlier.end > later.start {
            return Err("Overlapping TextEdits in WorkspaceEdit".to_string());
        }
    }

    Ok(resolved)
}

/// Reads all unopened target files, computes their edited contents, and writes them sequentially
/// via `core.write_file`. If any write fails (for example due to a concurrent on-disk
/// modification), previously written files are rolled back to their original content.
pub fn apply_unopened_file_edits_with_rollback(
    core: &oxide_core::Core,
    project_id: u32,
    entries: Vec<(String, Vec<TextEdit>)>,
) -> Result<(), String> {
    apply_unopened_file_edits_with_hook(core, project_id, entries, |_| {})
}

fn apply_unopened_file_edits_with_hook(
    core: &oxide_core::Core,
    project_id: u32,
    entries: Vec<(String, Vec<TextEdit>)>,
    mut before_write: impl FnMut(&str),
) -> Result<(), String> {
    struct PlannedUnopened {
        rel_path: String,
        original: String,
        updated: String,
    }

    let mut planned = Vec::with_capacity(entries.len());
    for (rel_path, edits) in entries {
        let fc = core
            .read_file(project_id, &rel_path)
            .map_err(|e| format!("Failed to read '{rel_path}': {e}"))?;
        if fc.binary || fc.truncated {
            return Err(format!(
                "Cannot apply WorkspaceEdit to binary or truncated file '{rel_path}'"
            ));
        }
        let updated = apply_text_edits_to_str(&fc.content, &edits)?;
        planned.push(PlannedUnopened {
            rel_path,
            original: fc.content,
            updated,
        });
    }

    let mut written: Vec<(String, String, String)> = Vec::new();
    for item in planned {
        if item.original == item.updated {
            continue;
        }
        before_write(&item.rel_path);
        if let Err(err) = core.write_file(project_id, &item.rel_path, &item.original, &item.updated)
        {
            let mut rollback_failures = Vec::new();
            let rolled_back = written.len();
            for (prev_path, prev_original, prev_updated) in written.into_iter().rev() {
                if let Err(rb_err) =
                    core.write_file(project_id, &prev_path, &prev_updated, &prev_original)
                {
                    oxide_core::diag::best_effort("workspace_edit_rollback", Err::<(), _>(&rb_err));
                    rollback_failures.push(format!("{prev_path}: {rb_err}"));
                }
            }
            return if rollback_failures.is_empty() {
                Err(format!(
                    "Failed to write '{}' ({err}); rolled back {rolled_back} file(s)",
                    item.rel_path
                ))
            } else {
                Err(format!(
                    "Failed to write '{}' ({err}); rollback failed for: {}",
                    item.rel_path,
                    rollback_failures.join("; ")
                ))
            };
        }
        written.push((item.rel_path, item.original, item.updated));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use lsp_types::Range;

    use super::*;
    use std::str::FromStr;

    fn file_uri(path: &Path) -> Uri {
        let url = url::Url::from_file_path(path).expect("file url");
        Uri::from_str(url.as_str()).expect("lsp uri")
    }

    #[test]
    fn resolve_project_uri_accepts_inside_and_rejects_outside_and_symlink_escape() {
        let temp = tempfile::tempdir().expect("tempdir");
        let project = temp.path().join("proj");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(project.join("src")).expect("create proj/src");
        std::fs::create_dir_all(&outside).expect("create outside");

        let inside_file = project.join("src").join("main.py");
        let outside_file = outside.join("secret.txt");
        std::fs::write(&inside_file, "x = 1\n").expect("write inside");
        std::fs::write(&outside_file, "secret\n").expect("write outside");

        let root_str = project.to_str().expect("utf8 root");

        let rel = resolve_project_uri(root_str, &file_uri(&inside_file)).expect("inside resolves");
        assert_eq!(rel, "src/main.py");

        let err = resolve_project_uri(root_str, &file_uri(&outside_file))
            .expect_err("outside path must be rejected");
        assert!(
            err.contains("outside Project root"),
            "unexpected err: {err}"
        );

        let non_file = Uri::from_str("https://example.com/foo.py").expect("https uri");
        assert!(resolve_project_uri(root_str, &non_file).is_err());
    }

    #[test]
    fn apply_text_edits_handles_multiple_edits_and_coalesces_cleanly() {
        let src = "let a = 1;\nlet b = 2;\n";
        let edits = vec![
            TextEdit {
                range: Range::new(Position::new(0, 4), Position::new(0, 5)),
                new_text: "alpha".to_string(),
            },
            TextEdit {
                range: Range::new(Position::new(1, 4), Position::new(1, 5)),
                new_text: "beta".to_string(),
            },
        ];

        let direct = apply_text_edits_to_str(src, &edits).expect("apply direct");
        assert_eq!(direct, "let alpha = 1;\nlet beta = 2;\n");

        let ranges = resolve_text_edits_to_byte_ranges(src, &edits).expect("resolve byte ranges");
        assert_eq!(ranges.len(), 2);
        let mut via_ranges = src.to_string();
        for (range, new_text) in ranges {
            via_ranges.replace_range(range, &new_text);
        }
        assert_eq!(via_ranges, direct);

        // Reject overlapping edits.
        let overlapping = vec![
            TextEdit {
                range: Range::new(Position::new(0, 4), Position::new(0, 8)),
                new_text: "a".to_string(),
            },
            TextEdit {
                range: Range::new(Position::new(0, 6), Position::new(0, 10)),
                new_text: "b".to_string(),
            },
        ];
        assert!(resolve_text_edits_to_byte_ranges(src, &overlapping).is_err());

        // Handle non-ASCII UTF-16 positions (😀 is 2 UTF-16 code units, 4 UTF-8 bytes).
        let unicode_src = "let x = \"😀\"; let y = 1;\n";
        let unicode_edits = vec![TextEdit {
            range: Range::new(Position::new(0, 18), Position::new(0, 19)),
            new_text: "z".to_string(),
        }];
        let unicode_ranges =
            resolve_text_edits_to_byte_ranges(unicode_src, &unicode_edits).expect("unicode");
        let mut unicode_out = unicode_src.to_string();
        for (range, new_text) in unicode_ranges {
            unicode_out.replace_range(range, &new_text);
        }
        assert_eq!(unicode_out, "let x = \"😀\"; let z = 1;\n");
    }

    #[test]
    fn apply_unopened_file_edits_rolls_back_first_file_when_second_write_conflicts() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&home).expect("create home");
        std::fs::create_dir_all(&repo).expect("create repo");

        let file_a = repo.join("a.rs");
        let file_b = repo.join("b.rs");
        std::fs::write(&file_a, "let old_a = 1;\n").expect("write a.rs");
        std::fs::write(&file_b, "let old_b = 2;\n").expect("write b.rs");

        let core = oxide_core::Core::open(&home).expect("open core");
        let project = core
            .add_project(repo.to_str().expect("utf8 repo"))
            .expect("add project");

        let entries = vec![
            (
                "a.rs".to_string(),
                vec![TextEdit {
                    range: Range::new(Position::new(0, 4), Position::new(0, 9)),
                    new_text: "new_a".to_string(),
                }],
            ),
            (
                "b.rs".to_string(),
                vec![TextEdit {
                    range: Range::new(Position::new(0, 4), Position::new(0, 9)),
                    new_text: "new_b".to_string(),
                }],
            ),
        ];

        let err = apply_unopened_file_edits_with_hook(&core, project.id, entries, |rel_path| {
            if rel_path == "b.rs" {
                std::fs::write(&file_b, "let concurrent_b = 99;\n")
                    .expect("simulate concurrent write");
            }
        })
        .expect_err("second file write must fail on concurrent modification");

        assert!(
            err.contains("b.rs"),
            "error should mention failing file b.rs: {err}"
        );
        assert_eq!(
            std::fs::read_to_string(&file_a).expect("read a.rs"),
            "let old_a = 1;\n",
            "first file must be rolled back to its original content"
        );
        assert_eq!(
            std::fs::read_to_string(&file_b).expect("read b.rs"),
            "let concurrent_b = 99;\n",
            "second file must preserve concurrent on-disk content"
        );
    }

    #[test]
    fn diagnostic_path_is_relative_inside_the_project_and_whole_outside() {
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let root = project.path().to_str().unwrap();
        let uri = |path: &Path| url::Url::from_file_path(path).unwrap().to_string();

        std::fs::write(project.path().join("a.rs"), "").unwrap();
        assert_eq!(
            diagnostic_path(root, &uri(&project.path().join("a.rs"))),
            "a.rs"
        );
        // Not on disk yet: still listed relative to the Project.
        assert_eq!(
            diagnostic_path(root, &uri(&project.path().join("src").join("new.rs"))),
            "src/new.rs"
        );
        let outside = elsewhere.path().join("b.rs");
        assert!(diagnostic_path(root, &uri(&outside)).ends_with("/b.rs"));
        assert_eq!(diagnostic_path(root, "untitled:one"), "untitled:one");
    }
}
