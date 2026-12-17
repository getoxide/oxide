#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]
//! GPUI Kit's in-process window driver must be opt-in and debug-only (ADR-0016).
//!
//! `crates/oxide-app` may expose an opt-in `driver` feature forwarding `gpui-kit/driver`,
//! omitted from `default` features so standard builds do not include it. `gpui-kit/driver-in-release`
//! must never be enabled anywhere in the workspace so shipped release binaries cannot be
//! controlled externally via `GPUI_KIT_DRIVER`.

use std::fs;
use std::path::{Path, PathBuf};

fn read_toml(path: &Path) -> String {
    fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

/// Strip `# ...` comments from a TOML line while preserving `#` inside quoted strings.
fn strip_toml_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let mut in_quotes = false;
        let mut escaped = false;
        let mut end = line.len();
        for (idx, ch) in line.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' if in_quotes => escaped = true,
                '"' => in_quotes = !in_quotes,
                '#' if !in_quotes => {
                    end = idx;
                    break;
                }
                _ => {}
            }
        }
        out.push_str(&line[..end]);
        out.push('\n');
    }
    out
}

fn workspace_manifests(app_dir: &Path) -> Vec<PathBuf> {
    let workspace_root = app_dir.parent().unwrap().parent().unwrap();
    let mut manifests = vec![workspace_root.join("Cargo.toml")];
    for entry in fs::read_dir(workspace_root.join("crates")).unwrap() {
        let path = entry.unwrap().path().join("Cargo.toml");
        if path.is_file() {
            manifests.push(path);
        }
    }
    manifests.sort();
    manifests
}

/// Extract the non-empty, trimmed lines belonging to `[section]` (until the next `[...]` header).
fn section_lines<'a>(text: &'a str, section: &str) -> Vec<&'a str> {
    let header = format!("[{section}]");
    let mut in_section = false;
    let mut lines = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            in_section = line == header;
            continue;
        }
        if in_section {
            lines.push(line);
        }
    }
    lines
}

#[test]
fn oxide_app_defines_opt_in_driver_feature_excluded_from_defaults() {
    let app_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = strip_toml_comments(&read_toml(&app_dir.join("Cargo.toml")));
    let features = section_lines(&manifest, "features");

    let driver_line = features
        .iter()
        .find(|line| line.starts_with("driver") && line[6..].trim_start().starts_with('='))
        .expect("oxide-app Cargo.toml [features] must define `driver`");
    assert!(
        driver_line.contains("\"gpui-kit/driver\""),
        "`driver` feature must forward `gpui-kit/driver`, got: {driver_line}"
    );

    let default_line = features
        .iter()
        .find(|line| line.starts_with("default") && line[7..].trim_start().starts_with('='))
        .expect("oxide-app Cargo.toml [features] must define `default`");
    assert!(
        !default_line.contains("\"driver\"") && !default_line.contains("\"gpui-kit/driver\""),
        "`default` features must not enable `driver`, got: {default_line}"
    );

    for line in &features {
        if !line.starts_with("driver") {
            assert!(
                !line.contains("\"driver\"") && !line.contains("\"gpui-kit/driver\""),
                "non-driver feature must not enable `driver`: {line}"
            );
        }
    }
}

#[test]
fn no_workspace_manifest_enables_driver_in_release_or_unconditional_driver() {
    let app_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let app_manifest = app_dir.join("Cargo.toml");

    for manifest_path in workspace_manifests(app_dir) {
        let stripped = strip_toml_comments(&read_toml(&manifest_path));

        assert!(
            !stripped.contains("driver-in-release"),
            "`driver-in-release` must never be enabled in any workspace manifest: {}",
            manifest_path.display()
        );

        // Check `gpui-kit/driver` is never enabled outside `oxide-app`'s `driver` feature.
        for line in stripped.lines() {
            let trimmed = line.trim();
            if trimmed.contains("gpui-kit/driver") {
                let is_app_driver_feature = manifest_path == app_manifest
                    && trimmed.starts_with("driver")
                    && trimmed[6..].trim_start().starts_with('=');
                assert!(
                    is_app_driver_feature,
                    "`gpui-kit/driver` may only appear in `oxide-app` `[features] driver = ...`, found `{trimmed}` in {}",
                    manifest_path.display()
                );
            }
        }

        // Check no `[features] default` or `[dependencies]` / `[workspace.dependencies]` enables `"driver"`.
        for line in section_lines(&stripped, "features") {
            if line.starts_with("default") && line[7..].trim_start().starts_with('=') {
                assert!(
                    !line.contains("\"driver\""),
                    "`default` features must not include `driver` in {}: {line}",
                    manifest_path.display()
                );
            }
        }
        for section in ["workspace.dependencies", "dependencies", "dev-dependencies"] {
            for line in section_lines(&stripped, section) {
                if line.starts_with("gpui-kit") {
                    assert!(
                        !line.contains("\"driver\""),
                        "gpui-kit dependency must not enable `driver` unconditionally in {} [{section}]: {line}",
                        manifest_path.display()
                    );
                }
            }
        }
    }
}
