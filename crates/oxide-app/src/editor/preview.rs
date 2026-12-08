//! File preview capabilities, raster classification, and Markdown preview source/link processing.

use gpui_kit::ImageFormat;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileViewMode {
    Code,
    Preview,
    Split,
}

/// Preview surfaces available for a file. Later preview kinds extend this classification without
/// changing the per-tab view-mode state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewCapability {
    None,
    DualMode,
    PreviewOnly(ImageFormat),
}

impl PreviewCapability {
    pub(crate) fn is_dual_mode(self) -> bool {
        self == Self::DualMode
    }

    pub(crate) fn is_preview_only(self) -> bool {
        matches!(self, Self::PreviewOnly(_))
    }

    pub(crate) fn image_format(self) -> Option<ImageFormat> {
        match self {
            Self::PreviewOnly(format) => Some(format),
            _ => None,
        }
    }
}

pub(crate) fn raster_image_format(path: &str) -> Option<ImageFormat> {
    let (_, extension) = path.rsplit_once('.')?;
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        "bmp" => Some(ImageFormat::Bmp),
        "ico" => Some(ImageFormat::Ico),
        "tiff" | "tif" => Some(ImageFormat::Tiff),
        _ => None,
    }
}

pub(crate) fn preview_capability(path: &str, language_override: Option<&str>) -> PreviewCapability {
    let is_markdown = match language_override {
        Some(language) => language == "markdown",
        None => path.rsplit_once('.').is_some_and(|(_, extension)| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "md" | "markdown" | "mdown" | "mkd"
            )
        }),
    };
    if is_markdown {
        PreviewCapability::DualMode
    } else if language_override.is_none() {
        raster_image_format(path).map_or(PreviewCapability::None, PreviewCapability::PreviewOnly)
    } else {
        PreviewCapability::None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MarkdownDocument {
    pub(crate) metadata: Vec<(String, String)>,
    pub(crate) markdown: String,
}

fn unquote_yaml_scalar(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

/// Separates a leading YAML frontmatter block from the Markdown body. Unsupported or unterminated
/// frontmatter is left untouched so the Markdown renderer can show the original source honestly.
pub(crate) fn extract_frontmatter(source: &str) -> MarkdownDocument {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return MarkdownDocument {
            metadata: Vec::new(),
            markdown: source.to_string(),
        };
    };

    let mut offset = 0;
    let mut closing = None;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            closing = Some(offset);
            break;
        }
        offset += line.len();
    }
    let Some(metadata_end) = closing else {
        return MarkdownDocument {
            metadata: Vec::new(),
            markdown: source.to_string(),
        };
    };
    let body_start = metadata_end
        + rest[metadata_end..]
            .split_inclusive('\n')
            .next()
            .map_or(0, str::len);
    let metadata = rest[..metadata_end]
        .lines()
        .filter_map(|line| {
            if line.starts_with([' ', '\t']) || line.trim_start().starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once(':')?;
            let key = key.trim();
            if key.is_empty() {
                return None;
            }
            Some((
                key.to_string(),
                unquote_yaml_scalar(value.trim()).to_string(),
            ))
        })
        .collect();

    MarkdownDocument {
        metadata,
        markdown: rest[body_start..].to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MarkdownLink {
    External(String),
    File(String),
    Anchor,
}

/// Classifies a Markdown destination and normalizes local links relative to the current file.
/// Every parent component must stay inside the same root; Core repeats canonical symlink checks
/// before reading the returned file.
pub(crate) fn normalize_markdown_link(markdown_path: &str, href: &str) -> Option<MarkdownLink> {
    let href = href.trim();
    if href.is_empty() || href.chars().any(char::is_control) {
        return None;
    }
    if href.starts_with('#') {
        return Some(MarkdownLink::Anchor);
    }
    if let Ok(url) = url::Url::parse(href) {
        return match url.scheme() {
            "http" | "https" => Some(MarkdownLink::External(href.to_string())),
            _ => None,
        };
    }
    if href.starts_with(['/', '\\']) || href.contains('\\') {
        return None;
    }

    let path = href.split(['#', '?']).next().unwrap_or_default();
    if path.is_empty() {
        return Some(MarkdownLink::Anchor);
    }
    let mut segments: Vec<&str> = markdown_path
        .rsplit_once('/')
        .map_or(Vec::new(), |(parent, _)| {
            parent.split('/').filter(|part| !part.is_empty()).collect()
        });
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            _ => segments.push(segment),
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some(MarkdownLink::File(segments.join("/")))
}

#[cfg(test)]
mod tests {
    use super::{MarkdownLink, extract_frontmatter, normalize_markdown_link, preview_capability};
    use gpui_kit::ImageFormat;

    #[test]
    fn classifies_only_markdown_as_dual_mode_for_this_slice() {
        for path in ["README.md", "guide.markdown", "notes.mdown", "index.mkd"] {
            assert!(preview_capability(path, None).is_dual_mode(), "{path}");
        }
        for path in ["main.rs", "image.svg", "table.csv", "diagram.mmd"] {
            assert!(!preview_capability(path, None).is_dual_mode(), "{path}");
        }
        assert!(preview_capability("notes.txt", Some("markdown")).is_dual_mode());
        assert!(!preview_capability("README.md", Some("plaintext")).is_dual_mode());
    }

    #[test]
    fn classifies_every_supported_raster_extension_as_preview_only() {
        for (path, format) in [
            ("pixel.png", ImageFormat::Png),
            ("photo.jpg", ImageFormat::Jpeg),
            ("photo.jpeg", ImageFormat::Jpeg),
            ("animated.gif", ImageFormat::Gif),
            ("animated.webp", ImageFormat::Webp),
            ("bitmap.bmp", ImageFormat::Bmp),
            ("icon.ico", ImageFormat::Ico),
            ("scan.tiff", ImageFormat::Tiff),
            ("scan.tif", ImageFormat::Tiff),
        ] {
            let capability = preview_capability(path, None);
            assert!(capability.is_preview_only(), "{path}");
            assert_eq!(capability.image_format(), Some(format), "{path}");
            assert!(!capability.is_dual_mode(), "{path}");
        }
        assert!(!preview_capability("archive.zip", None).is_preview_only());
        assert!(!preview_capability("pixel.png", Some("plaintext")).is_preview_only());
    }

    #[test]
    fn extracts_leading_frontmatter_and_preserves_the_markdown_body() {
        let document = extract_frontmatter(
            "---\r\ntitle: Architecture\r\nowner: \"Core team\"\r\n---\r\n# Design\r\n\r\nBody\r\n",
        );
        assert_eq!(
            document.metadata,
            vec![
                ("title".to_string(), "Architecture".to_string()),
                ("owner".to_string(), "Core team".to_string()),
            ]
        );
        assert_eq!(document.markdown, "# Design\n\nBody\n");

        let ordinary = extract_frontmatter("---\nnot closed\n# Heading\n");
        assert!(ordinary.metadata.is_empty());
        assert_eq!(ordinary.markdown, "---\nnot closed\n# Heading\n");
        assert!(
            extract_frontmatter("\n---\ntitle: Not leading\n---\n")
                .metadata
                .is_empty()
        );
    }

    #[test]
    fn normalizes_relative_links_without_allowing_root_escapes() {
        assert_eq!(
            normalize_markdown_link("docs/guide/README.md", "../adr/0016-security.md#rules"),
            Some(MarkdownLink::File("docs/adr/0016-security.md".to_string()))
        );
        assert_eq!(
            normalize_markdown_link("README.md", "./docs/./architecture.md?raw=1"),
            Some(MarkdownLink::File("docs/architecture.md".to_string()))
        );
        assert_eq!(
            normalize_markdown_link("docs/README.md", "https://example.com/a#b"),
            Some(MarkdownLink::External(
                "https://example.com/a#b".to_string()
            ))
        );
        assert_eq!(
            normalize_markdown_link("docs/README.md", "http://example.com"),
            Some(MarkdownLink::External("http://example.com".to_string()))
        );
        assert_eq!(
            normalize_markdown_link("docs/README.md", "#section"),
            Some(MarkdownLink::Anchor)
        );
        for href in [
            "../secret.md",
            "/etc/passwd",
            "file:///etc/passwd",
            "mailto:dev@example.com",
            "C:\\secret.md",
            "..\\secret.md",
        ] {
            assert_eq!(normalize_markdown_link("README.md", href), None, "{href}");
        }
    }
}
