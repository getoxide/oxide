//! Material Icon Theme icons for the Files view, resolved from file and folder names like VS Code.
//!
//! The theme's mappings and SVGs are vendored as one gzipped JSON bundle by
//! `tools/vendor-file-icons.mjs` and decoded on first use. Icons are served to GPUI as
//! `file-icons/<icon>.svg` assets and drawn with `img`, which keeps their colours.

use std::collections::HashMap;
use std::io::Read as _;
use std::sync::OnceLock;

use gpui_kit::SharedString;
use oxide_core::diag;
use serde::Deserialize;

const BUNDLE_GZ: &[u8] = include_bytes!("../../assets/file-icons/material-icons.json.gz");
/// Asset path prefix under which [`crate::assets::OxideAssets`] serves the icons.
pub const ASSET_PREFIX: &str = "file-icons/";

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mappings {
    #[serde(default)]
    file_extensions: HashMap<String, String>,
    #[serde(default)]
    file_names: HashMap<String, String>,
    #[serde(default)]
    folder_names: HashMap<String, String>,
    #[serde(default)]
    folder_names_expanded: HashMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bundle {
    file: String,
    folder: String,
    folder_expanded: String,
    #[serde(flatten)]
    dark: Mappings,
    #[serde(default)]
    light: Mappings,
    #[serde(default)]
    icons: HashMap<String, String>,
}

fn bundle() -> &'static Bundle {
    static BUNDLE: OnceLock<Bundle> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        let mut json = Vec::new();
        let decoded = flate2::read::GzDecoder::new(BUNDLE_GZ)
            .read_to_end(&mut json)
            .map_err(|error| error.to_string())
            .and_then(|_| serde_json::from_slice(&json).map_err(|error| error.to_string()));
        decoded.unwrap_or_else(|error| {
            diag::best_effort("decode the file icon bundle", Err::<(), _>(error));
            Bundle::default()
        })
    })
}

impl Bundle {
    fn lookup<'a>(
        &'a self,
        light: bool,
        map: impl Fn(&'a Mappings) -> &'a HashMap<String, String>,
        key: &str,
    ) -> Option<&'a str> {
        light
            .then(|| map(&self.light).get(key))
            .flatten()
            .or_else(|| map(&self.dark).get(key))
            .map(String::as_str)
    }

    fn file_icon(&self, name: &str, light: bool) -> &str {
        let lower = name.to_lowercase();
        if let Some(icon) = self.lookup(light, |m| &m.file_names, &lower) {
            return icon;
        }
        // Longest compound extension first, as VS Code does: `a.spec.ts` tries `spec.ts`, then `ts`.
        lower
            .char_indices()
            .filter(|&(ix, ch)| ch == '.' && ix + 1 < lower.len())
            .find_map(|(ix, _)| self.lookup(light, |m| &m.file_extensions, &lower[ix + 1..]))
            .unwrap_or(&self.file)
    }

    fn folder_icon(&self, name: &str, expanded: bool, light: bool) -> &str {
        let lower = name.to_lowercase();
        if expanded {
            self.lookup(light, |m| &m.folder_names_expanded, &lower)
                .unwrap_or(&self.folder_expanded)
        } else {
            self.lookup(light, |m| &m.folder_names, &lower)
                .unwrap_or(&self.folder)
        }
    }
}

fn asset_path(icon: &str) -> SharedString {
    format!("{ASSET_PREFIX}{icon}.svg").into()
}

/// The asset path of the icon for a file named `name`.
pub fn file_icon_path(name: &str, light: bool) -> SharedString {
    asset_path(bundle().file_icon(name, light))
}

/// The asset path of the icon for a folder named `name`, open or closed.
pub fn folder_icon_path(name: &str, expanded: bool, light: bool) -> SharedString {
    asset_path(bundle().folder_icon(name, expanded, light))
}

/// The SVG bytes of an asset path under [`ASSET_PREFIX`], if the bundle has that icon.
pub fn load_svg(path: &str) -> Option<&'static [u8]> {
    let icon = path.strip_prefix(ASSET_PREFIX)?.strip_suffix(".svg")?;
    bundle().icons.get(icon).map(String::as_bytes)
}

/// Every icon asset path in the bundle.
pub fn asset_paths() -> impl Iterator<Item = SharedString> {
    bundle().icons.keys().map(|icon| asset_path(icon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_resolve_by_name_then_longest_extension() {
        assert_eq!(file_icon_path("main.rs", false), "file-icons/rust.svg");
        assert_eq!(
            file_icon_path("package.json", false),
            "file-icons/nodejs.svg"
        );
        assert_eq!(file_icon_path("Cargo.toml", false), "file-icons/toml.svg");
        assert_eq!(file_icon_path("README.md", false), "file-icons/readme.svg");
        assert_eq!(
            file_icon_path("app.spec.ts", false),
            "file-icons/test-ts.svg"
        );
        assert_eq!(
            file_icon_path("index.ts", false),
            "file-icons/typescript.svg"
        );
        assert_eq!(file_icon_path("no-extension", false), "file-icons/file.svg");
        assert_eq!(file_icon_path("trailing.", false), "file-icons/file.svg");
    }

    #[test]
    fn folders_resolve_by_name_and_state() {
        assert_eq!(
            folder_icon_path("src", false, false),
            "file-icons/folder-src.svg"
        );
        assert_eq!(
            folder_icon_path("src", true, false),
            "file-icons/folder-src-open.svg"
        );
        assert_eq!(
            folder_icon_path("whatever", false, false),
            "file-icons/folder.svg"
        );
        assert_eq!(
            folder_icon_path("whatever", true, false),
            "file-icons/folder-open.svg"
        );
    }

    #[test]
    fn every_resolved_icon_has_an_svg() {
        for path in [
            file_icon_path("main.rs", true),
            folder_icon_path(".github", true, true),
            file_icon_path("x", false),
        ] {
            assert!(
                load_svg(&path).is_some_and(|svg| svg.starts_with(b"<svg")),
                "{path}"
            );
        }
        assert!(load_svg("file-icons/missing-icon.svg").is_none());
        assert!(asset_paths().count() > 1000);
    }
}
