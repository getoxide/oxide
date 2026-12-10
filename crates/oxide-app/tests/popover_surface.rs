//! Menus and popovers share one surface style (spec #770, ticket #792): gpui-kit's
//! `popover_style` (popover fill, ring edge, shadow and radius), the style of its own menus and
//! popovers. A floating surface Oxide draws itself uses it too, so the app's source never sets a
//! shadow of its own.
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

#[test]
fn floating_surfaces_use_the_shared_popover_style() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    source_files(&src, &mut files);
    let own_shadow = [
        ".shadow_sm()",
        ".shadow_md()",
        ".shadow_lg()",
        ".shadow_xl()",
        ".shadow_2xl()",
    ];
    let mut offenders = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        for (index, line) in source.lines().enumerate() {
            if own_shadow.iter().any(|shadow| line.contains(shadow)) {
                offenders.push(format!(
                    "{}:{}: {}",
                    file.strip_prefix(&src).unwrap().display(),
                    index + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these surfaces set their own shadow; use gpui-kit's `popover_style(cx)`:\n{}",
        offenders.join("\n")
    );
}
