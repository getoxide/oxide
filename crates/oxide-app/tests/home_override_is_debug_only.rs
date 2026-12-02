#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]
//! The data-folder override must not exist in a release build (ADR-0016): a release build always
//! keeps its data in `~/.oxide`. A release build is not run by the tests, so they pin the shape
//! that makes it impossible: the only code that reads `OXIDE_HOME` is compiled out unless
//! `debug_assertions` is on, and the resolver is told whether this is a debug build by
//! `cfg!(debug_assertions)`.

use std::fs;
use std::path::{Path, PathBuf};

/// The variable as a string literal, which is how code reads it; prose may still name it.
const LITERAL: &str = "\"OXIDE_HOME\"";

fn read_source(path: &Path) -> String {
    fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn only_a_module_compiled_out_of_release_builds_reads_the_home_override() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lib = read_source(&root.join("src/lib.rs"));
    let start = lib
        .find("mod debug_home_override {")
        .expect("the debug home override module");
    let end = start + lib[start..].find("\n}\n").expect("the end of the module");
    assert!(
        lib[..start]
            .trim_end()
            .ends_with("#[cfg(debug_assertions)]"),
        "the module must be gated by #[cfg(debug_assertions)] alone"
    );
    assert!(lib[start..end].contains(LITERAL), "the module reads it");

    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    sources(&root.join("../oxide-core/src"), &mut files);
    for file in files {
        let text = read_source(&file);
        let outside = if file == root.join("src/lib.rs") {
            format!("{}{}", &text[..start], &text[end..])
        } else {
            text
        };
        assert!(
            !outside.contains(LITERAL),
            "OXIDE_HOME is read outside the debug-only module, in {}",
            file.display()
        );
    }
}

#[test]
fn the_home_resolver_is_told_a_build_is_debug_only_by_cfg() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lib = read_source(&root.join("src/lib.rs"));
    let call = lib
        .find("resolve_home(&base,")
        .expect("the call to the resolver");
    let call_end = lib[call..].find(';').unwrap();
    assert!(
        lib[call..call + call_end].contains("cfg!(debug_assertions)"),
        "resolve_home must be given cfg!(debug_assertions)"
    );
}
