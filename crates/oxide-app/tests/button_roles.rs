//! Buttons with the same role have the same height everywhere (spec #770, ticket #792): a button
//! takes its size from its `ButtonRole` (toolbar 24 px, dense Code workspace bar 20 px, command
//! 32 px), never from a size of its own.
#![allow(
    clippy::unwrap_used,
    reason = "test support: a failed unwrap is a test failure"
)]

use std::path::{Path, PathBuf};

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            source_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The source of `file` without its unit-test module.
fn production_source(file: &Path) -> String {
    let source = std::fs::read_to_string(file).unwrap();
    match source.find("#[cfg(test)]\nmod tests") {
        Some(cut) => source[..cut].to_string(),
        None => source,
    }
}

#[test]
fn every_button_takes_its_height_from_a_role() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    source_files(&src, &mut files);
    let own_size = [".xsmall()", ".small()", ".medium()", ".large()"];
    let mut offenders = Vec::new();
    for file in files {
        let source = production_source(&file);
        let lines: Vec<&str> = source.lines().collect();
        for (start, line) in lines.iter().enumerate() {
            if !line.contains("Button::new(") {
                continue;
            }
            // The builder chain of this button: its next lines up to its click handler.
            for (offset, chained) in lines.iter().enumerate().skip(start + 1).take(12) {
                let trimmed = chained.trim();
                if own_size.contains(&trimmed) {
                    offenders.push(format!(
                        "{}:{}: {trimmed}",
                        file.strip_prefix(&src).unwrap().display(),
                        offset + 1
                    ));
                    break;
                }
                if trimmed.contains("Button::new(") || trimmed.starts_with(".on_click") {
                    break;
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these buttons set their own size; use `.with_size(ButtonRole::...size())`:\n{}",
        offenders.join("\n")
    );
}
