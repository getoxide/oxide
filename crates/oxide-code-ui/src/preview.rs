//! File preview capabilities, bounded delimited parsing, raster classification, and Markdown processing.

use gpui_kit::ImageFormat;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileViewMode {
    Code,
    Preview,
    Split,
}

/// The size of body text in the Markdown preview, in pixels.
pub(crate) const MARKDOWN_BODY_FONT_SIZE: f32 = 15.0;

// Bound the retained GPUI tree to 2,500 cells while still parsing the complete source for totals.
pub const DELIMITED_PREVIEW_ROW_LIMIT: usize = 100;
pub const DELIMITED_PREVIEW_COLUMN_LIMIT: usize = 25;

/// Delimited text dialect selected from the file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimitedKind {
    Csv,
    Tsv,
}

impl DelimitedKind {
    fn delimiter(self) -> char {
        match self {
            Self::Csv => ',',
            Self::Tsv => '\t',
        }
    }
}

/// Maximum numbers of parsed records and fields retained for rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelimitedBounds {
    rows: usize,
    columns: usize,
}

impl DelimitedBounds {
    pub const fn new(rows: usize, columns: usize) -> Self {
        Self { rows, columns }
    }
}

/// Bounded table cells plus totals for the complete parsed input. The first record is the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelimitedTable {
    rows: Vec<Vec<String>>,
    display_rows: Vec<Vec<String>>,
    column_widths: Vec<usize>,
    total_rows: usize,
    total_columns: usize,
    bounds: DelimitedBounds,
}

impl DelimitedTable {
    pub fn rows(&self) -> &[Vec<String>] {
        &self.rows
    }

    pub fn display_rows(&self) -> &[Vec<String>] {
        &self.display_rows
    }

    pub fn column_widths(&self) -> &[usize] {
        &self.column_widths
    }

    pub const fn total_rows(&self) -> usize {
        self.total_rows
    }

    pub const fn total_columns(&self) -> usize {
        self.total_columns
    }

    pub const fn displayed_columns(&self) -> usize {
        if self.total_columns < self.bounds.columns {
            self.total_columns
        } else {
            self.bounds.columns
        }
    }

    pub const fn is_truncated(&self) -> bool {
        self.total_rows > self.bounds.rows || self.total_columns > self.bounds.columns
    }
}

#[derive(Default)]
struct DelimitedParseState {
    rows: Vec<Vec<String>>,
    total_rows: usize,
    total_columns: usize,
    current_row: Vec<String>,
    current_field: String,
    current_columns: usize,
}

impl DelimitedParseState {
    fn finish_field(&mut self, bounds: DelimitedBounds) {
        if self.total_rows < bounds.rows && self.current_columns < bounds.columns {
            self.current_row
                .push(std::mem::take(&mut self.current_field));
        } else {
            self.current_field.clear();
        }
        self.current_columns += 1;
    }

    fn finish_record(&mut self, bounds: DelimitedBounds) {
        self.finish_field(bounds);
        self.total_columns = self.total_columns.max(self.current_columns);
        if self.total_rows < bounds.rows {
            self.rows.push(std::mem::take(&mut self.current_row));
        }
        self.total_rows += 1;
        self.current_columns = 0;
    }

    fn into_table(self, bounds: DelimitedBounds) -> DelimitedTable {
        let displayed_columns = self.total_columns.min(bounds.columns);
        let mut max_chars = vec![0usize; displayed_columns];
        let display_rows = self
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|value| value.replace('\n', " ↵ "))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (row_ix, row) in display_rows.iter().enumerate() {
            for (col_ix, max) in max_chars.iter_mut().enumerate() {
                let value = row.get(col_ix).map_or("", String::as_str);
                let len = if row_ix == 0 && value.is_empty() {
                    format!("Column {}", col_ix + 1).chars().count()
                } else {
                    value.chars().count()
                };
                *max = (*max).max(len);
            }
        }
        let column_widths = max_chars;
        DelimitedTable {
            rows: self.rows,
            display_rows,
            column_widths,
            total_rows: self.total_rows,
            total_columns: self.total_columns,
            bounds,
        }
    }
}

/// Parses RFC 4180 records, retaining only the requested display bounds while counting everything.
/// CRLF, LF, and CR newlines inside quoted cells are normalized to LF for native text rendering.
pub fn parse_delimited(
    source: &str,
    kind: DelimitedKind,
    bounds: DelimitedBounds,
) -> DelimitedTable {
    let mut state = DelimitedParseState::default();
    let mut chars = source.chars().peekable();
    let mut in_quotes = false;
    let mut at_field_start = true;
    let mut record_touched = false;

    while let Some(character) = chars.next() {
        record_touched = true;
        if in_quotes {
            match character {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    state.current_field.push('"');
                }
                '"' => in_quotes = false,
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    state.current_field.push('\n');
                }
                '\n' => state.current_field.push('\n'),
                _ => state.current_field.push(character),
            }
            continue;
        }

        match character {
            '"' if at_field_start => {
                in_quotes = true;
                at_field_start = false;
            }
            character if character == kind.delimiter() => {
                state.finish_field(bounds);
                at_field_start = true;
            }
            '\r' | '\n' => {
                if character == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                state.finish_record(bounds);
                at_field_start = true;
                record_touched = false;
            }
            _ => {
                state.current_field.push(character);
                at_field_start = false;
            }
        }
    }

    if record_touched {
        state.finish_record(bounds);
    }
    state.into_table(bounds)
}

/// Preview surfaces available for a file. Later preview kinds extend this classification without
/// changing the per-tab view-mode state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewCapability {
    None,
    DualMode(PreviewKind),
    PreviewOnly(ImageFormat),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Markdown,
    Delimited(DelimitedKind),
    Svg,
    Mermaid,
}

impl PreviewKind {
    pub(crate) fn element_prefix(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Delimited(_) => "delimited",
            Self::Svg => "svg",
            Self::Mermaid => "mermaid",
        }
    }
}

impl PreviewCapability {
    pub fn is_dual_mode(self) -> bool {
        matches!(self, Self::DualMode(_))
    }

    pub(crate) fn delimited_kind(self) -> Option<DelimitedKind> {
        match self {
            Self::DualMode(PreviewKind::Delimited(kind)) => Some(kind),
            _ => None,
        }
    }

    pub(crate) fn is_markdown(self) -> bool {
        matches!(self, Self::DualMode(PreviewKind::Markdown))
    }

    pub(crate) fn is_svg(self) -> bool {
        matches!(self, Self::DualMode(PreviewKind::Svg))
    }

    pub(crate) fn is_mermaid(self) -> bool {
        matches!(self, Self::DualMode(PreviewKind::Mermaid))
    }

    pub fn is_preview_only(self) -> bool {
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

pub(crate) fn markdown_image_format(path: &str) -> Option<ImageFormat> {
    if path
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("svg"))
    {
        Some(ImageFormat::Svg)
    } else {
        raster_image_format(path)
    }
}

pub fn preview_capability(path: &str, language_override: Option<&str>) -> PreviewCapability {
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
        PreviewCapability::DualMode(PreviewKind::Markdown)
    } else if language_override.is_none() {
        let delimited = path.rsplit_once('.').and_then(|(_, extension)| {
            match extension.to_ascii_lowercase().as_str() {
                "csv" => Some(DelimitedKind::Csv),
                "tsv" => Some(DelimitedKind::Tsv),
                _ => None,
            }
        });
        if let Some(kind) = delimited {
            PreviewCapability::DualMode(PreviewKind::Delimited(kind))
        } else if path
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("svg"))
        {
            PreviewCapability::DualMode(PreviewKind::Svg)
        } else if path.rsplit_once('.').is_some_and(|(_, extension)| {
            matches!(extension.to_ascii_lowercase().as_str(), "mmd" | "mermaid")
        }) {
            PreviewCapability::DualMode(PreviewKind::Mermaid)
        } else {
            raster_image_format(path)
                .map_or(PreviewCapability::None, PreviewCapability::PreviewOnly)
        }
    } else {
        PreviewCapability::None
    }
}

fn svg_length(value: &str) -> Option<f64> {
    let value = value.trim();
    let number = value.strip_suffix("px").unwrap_or(value);
    let length = number.parse::<f64>().ok()?;
    (length.is_finite() && length > 0.0).then_some(length)
}

fn rounded_svg_dimension(value: f64) -> Option<u32> {
    (value.is_finite() && value > 0.0 && value <= f64::from(u32::MAX))
        .then(|| value.round().max(1.0) as u32)
}

/// Validates an SVG XML document and extracts its natural dimensions from absolute root lengths,
/// falling back to the root `viewBox` when lengths are absent or relative.
pub fn svg_dimensions(source: &str) -> Result<Option<(u32, u32)>, String> {
    let document = roxmltree::Document::parse(source).map_err(|error| error.to_string())?;
    let root = document.root_element();
    if root.tag_name().name() != "svg" {
        return Err("The XML root element is not SVG.".to_string());
    }
    if let Some((width, height)) = root.attribute("width").zip(root.attribute("height"))
        && let Some((width, height)) = svg_length(width).zip(svg_length(height))
        && let Some(dimensions) = rounded_svg_dimension(width).zip(rounded_svg_dimension(height))
    {
        return Ok(Some(dimensions));
    }
    let Some(view_box) = root.attribute("viewBox") else {
        return Ok(None);
    };
    let values = view_box
        .split(|character: char| character.is_ascii_whitespace() || character == ',')
        .filter(|value| !value.is_empty())
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let [_, _, width, height] = values.as_slice() else {
        return Ok(None);
    };
    Ok(rounded_svg_dimension(*width).zip(rounded_svg_dimension(*height)))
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
    Anchor(String),
}

fn normalize_anchor_slug(fragment: &str) -> String {
    percent_encoding::percent_decode_str(fragment.trim_start_matches('#').trim())
        .decode_utf8_lossy()
        .to_lowercase()
}

/// Classifies a Markdown destination and normalizes local links relative to the current file.
/// Every parent component must stay inside the same root; Core repeats canonical symlink checks
/// before reading the returned file.
pub(crate) fn normalize_markdown_link(markdown_path: &str, href: &str) -> Option<MarkdownLink> {
    let href = href.trim();
    if href.is_empty() || href.chars().any(char::is_control) {
        return None;
    }
    if let Some(fragment) = href.strip_prefix('#') {
        return Some(MarkdownLink::Anchor(normalize_anchor_slug(fragment)));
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
        let fragment = href.split_once('#').map_or("", |(_, f)| f);
        return Some(MarkdownLink::Anchor(normalize_anchor_slug(fragment)));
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

fn strip_inline_markdown_for_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<'
            && let Some(rel_end) = chars[i..].iter().position(|&c| c == '>')
        {
            i += rel_end + 1;
            continue;
        }
        if chars[i] == '['
            && let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let inner: String = chars[i + 1..i + 1 + close_bracket].iter().collect();
            let after_bracket = i + 1 + close_bracket + 1;
            if chars.get(after_bracket) == Some(&'(')
                && let Some(close_paren) = chars[after_bracket + 1..].iter().position(|&c| c == ')')
            {
                out.push_str(&inner);
                i = after_bracket + 1 + close_paren + 1;
                continue;
            }
        }
        if !matches!(chars[i], '`' | '*') {
            out.push(chars[i]);
        }
        i += 1;
    }
    out
}

/// Computes the GitHub-style anchor slug for a Markdown heading title.
pub(crate) fn github_heading_slug(raw: &str) -> String {
    let plain = strip_inline_markdown_for_slug(raw);
    let mut slug = String::with_capacity(plain.len());
    for ch in plain.trim().chars() {
        for lower in ch.to_lowercase() {
            if lower.is_alphanumeric() || lower == '-' || lower == '_' {
                slug.push(lower);
            } else if lower == ' ' {
                slug.push('-');
            }
        }
    }
    slug.trim_matches('-').to_string()
}

fn parse_html_anchor_id(line: &str) -> Option<(usize, usize, String)> {
    let lower = line.to_ascii_lowercase();
    let a_pos = lower.find("<a ")?;
    let rest = &line[a_pos..];
    let lower_rest = &lower[a_pos..];
    let tag_end = rest.find('>')?;
    let attrs = &rest[..tag_end];
    let lower_attrs = &lower_rest[..tag_end];
    for attr in ["id=", "name="] {
        if let Some(pos) = lower_attrs.find(attr) {
            let after_eq = &attrs[pos + attr.len()..];
            let (quote, rest_val) = if let Some(v) = after_eq.strip_prefix('"') {
                ('"', v)
            } else if let Some(v) = after_eq.strip_prefix('\'') {
                ('\'', v)
            } else {
                continue;
            };
            if let Some(end_q) = rest_val.find(quote) {
                let id = rest_val[..end_q].trim();
                if !id.is_empty() {
                    return Some((a_pos, a_pos + tag_end + 1, id.to_lowercase()));
                }
            }
        }
    }
    None
}

fn parse_atx_heading_range(line: &str) -> Option<(usize, usize)> {
    let trimmed = line.trim_start();
    let leading = line.len() - trimmed.len();
    if leading > 3 {
        return None;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after_hashes = &trimmed[hashes..];
    if !after_hashes.is_empty() && !after_hashes.starts_with([' ', '\t']) {
        return None;
    }
    let content = after_hashes.trim_start();
    let content_start = leading + hashes + (after_hashes.len() - content.len());
    let trimmed_end = content.trim_end();
    let without_closing = trimmed_end
        .trim_end_matches('#')
        .trim_end_matches([' ', '\t']);
    let title = if trimmed_end.ends_with('#')
        && (without_closing.len() < trimmed_end.trim_end_matches('#').len()
            || trimmed_end.chars().all(|c| c == '#'))
    {
        without_closing
    } else {
        trimmed_end
    };
    Some((content_start, content_start + title.len()))
}

fn parse_html_heading_range(line: &str) -> Option<(usize, usize)> {
    let trimmed = line.trim_start();
    let leading = line.len() - trimmed.len();
    let lower = trimmed.to_ascii_lowercase();
    let level = lower.strip_prefix("<h")?.as_bytes().first().copied()?;
    if !(b'1'..=b'6').contains(&level) {
        return None;
    }
    let open_end = trimmed.find('>')?;
    let close_tag = format!("</h{}>", level as char);
    let close_rel = lower[open_end + 1..].find(&close_tag)?;
    let start = leading + open_end + 1;
    let end = start + close_rel;
    Some((start, end))
}

/// Finds the first heading matching `target_slug` across local Markdown items.
pub(crate) fn find_markdown_heading(
    items: &[oxide_ui::widgets::markdown::LocalMarkdownItem],
    segment_ids: &[oxide_ui::widgets::markdown::MarkdownSegmentId],
    target_slug: &str,
) -> Option<(
    oxide_ui::widgets::markdown::MarkdownSegmentId,
    std::ops::Range<usize>,
    String,
)> {
    let mut seen_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for (item, &segment_id) in items.iter().zip(segment_ids.iter()) {
        let oxide_ui::widgets::markdown::MarkdownSegment::Text(markdown) = &item.segment else {
            continue;
        };
        let md = markdown.as_ref();
        let mut offset = 0usize;
        let mut in_fence: Option<char> = None;
        for line_with_nl in md.split_inclusive('\n') {
            let line = line_with_nl.trim_end_matches(['\r', '\n']);
            let line_start = offset;
            offset += line_with_nl.len();
            let trimmed = line.trim_start();
            if let Some(fence_ch) = in_fence {
                if trimmed
                    .bytes()
                    .take_while(|&b| b as char == fence_ch)
                    .count()
                    >= 3
                {
                    in_fence = None;
                }
                continue;
            }
            if trimmed.starts_with("```") {
                in_fence = Some('`');
                continue;
            }
            if trimmed.starts_with("~~~") {
                in_fence = Some('~');
                continue;
            }
            if let Some((rel_start, rel_end, anchor_id)) = parse_html_anchor_id(line)
                && anchor_id == target_slug
            {
                return Some((
                    segment_id,
                    (line_start + rel_start)..(line_start + rel_end),
                    anchor_id,
                ));
            }
            let title_rel =
                parse_atx_heading_range(line).or_else(|| parse_html_heading_range(line));
            if let Some((rel_start, rel_end)) = title_rel {
                let raw_title = &line[rel_start..rel_end];
                let base_slug = github_heading_slug(raw_title);
                if base_slug.is_empty() {
                    continue;
                }
                let count = seen_counts.entry(base_slug.clone()).or_insert(0);
                let effective_slug = if *count == 0 {
                    base_slug
                } else {
                    format!("{base_slug}-{}", *count)
                };
                *count += 1;
                if effective_slug == target_slug {
                    let plain = strip_inline_markdown_for_slug(raw_title).trim().to_string();
                    return Some((
                        segment_id,
                        (line_start + rel_start)..(line_start + rel_end),
                        plain,
                    ));
                }
            }
        }
    }
    None
}

/// Resolves a local Markdown image to a root-relative path without touching the filesystem.
/// Core's bounded binary reader remains the authority for canonical root and symlink containment.
pub(crate) fn normalize_markdown_image(markdown_path: &str, source: &str) -> Option<String> {
    let source = source.trim();
    if source.is_empty() || source.chars().any(char::is_control) {
        return None;
    }
    if url::Url::parse(source).is_ok() || source.starts_with(['/', '\\']) || source.contains('\\') {
        return None;
    }
    let encoded_path = source.split(['#', '?']).next().unwrap_or_default();
    if encoded_path.is_empty() {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(encoded_path)
        .decode_utf8()
        .ok()?;
    if decoded.starts_with(['/', '\\'])
        || decoded.contains('\\')
        || decoded.chars().any(char::is_control)
    {
        return None;
    }

    let mut segments: Vec<&str> = markdown_path
        .rsplit_once('/')
        .map_or(Vec::new(), |(parent, _)| {
            parent.split('/').filter(|part| !part.is_empty()).collect()
        });
    for segment in decoded.split('/') {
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
    Some(segments.join("/"))
}

#[cfg(test)]
mod tests {
    use super::{
        DelimitedBounds, DelimitedKind, MarkdownLink, extract_frontmatter,
        normalize_markdown_image, normalize_markdown_link, parse_delimited, preview_capability,
        svg_dimensions,
    };
    use gpui_kit::ImageFormat;

    #[test]
    fn classifies_markdown_and_delimited_text_as_dual_mode() {
        for path in ["README.md", "guide.markdown", "notes.mdown", "index.mkd"] {
            let capability = preview_capability(path, None);
            assert!(capability.is_dual_mode(), "{path}");
            assert_eq!(capability.delimited_kind(), None, "{path}");
        }
        for (path, kind) in [
            ("table.csv", DelimitedKind::Csv),
            ("table.tsv", DelimitedKind::Tsv),
        ] {
            let capability = preview_capability(path, None);
            assert!(capability.is_dual_mode(), "{path}");
            assert_eq!(capability.delimited_kind(), Some(kind), "{path}");
        }
        for path in ["image.svg", "image.SVG"] {
            let capability = preview_capability(path, None);
            assert!(capability.is_dual_mode(), "{path}");
            assert!(capability.is_svg(), "{path}");
        }
        for path in ["diagram.mmd", "diagram.mermaid"] {
            let capability = preview_capability(path, None);
            assert!(capability.is_dual_mode(), "{path}");
            assert!(capability.is_mermaid(), "{path}");
        }
        assert!(!preview_capability("main.rs", None).is_dual_mode());
        assert!(!preview_capability("image.svg", Some("plaintext")).is_dual_mode());
        assert!(preview_capability("notes.txt", Some("markdown")).is_dual_mode());
        assert!(!preview_capability("README.md", Some("plaintext")).is_dual_mode());
        assert!(!preview_capability("table.csv", Some("plaintext")).is_dual_mode());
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
    fn extracts_svg_dimensions_from_root_lengths_or_view_box() {
        for (source, expected) in [
            (
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80.4px" />"#,
                Some((120, 80)),
            ),
            (
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 480" />"#,
                Some((640, 480)),
            ),
            (
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="10, 20, 300.6, 200.4" />"#,
                Some((301, 200)),
            ),
            (
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="50%" viewBox="0 0 32 16" />"#,
                Some((32, 16)),
            ),
            (
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" />"#,
                None,
            ),
        ] {
            assert_eq!(svg_dimensions(source).ok().flatten(), expected, "{source}");
        }
        assert!(svg_dimensions("<svg><path></svg>").is_err());
        assert!(svg_dimensions("<html width=\"10\" height=\"10\" />").is_err());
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
            Some(MarkdownLink::Anchor("section".to_string()))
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

    #[test]
    fn normalizes_local_markdown_images_inside_the_markdown_root() {
        for (markdown_path, source, expected) in [
            (
                "docs/guide/README.md",
                "../assets/My%20Diagram.png?raw=1#preview",
                "docs/assets/My Diagram.png",
            ),
            (
                "docs/guide/README.md",
                "./images/logo.svg#icon",
                "docs/guide/images/logo.svg",
            ),
            (
                "docs/guide/README.md",
                "../../assets/photo.webp",
                "assets/photo.webp",
            ),
            (
                "README.md",
                "images/hash%23and%3Fquery.jpg?raw=1",
                "images/hash#and?query.jpg",
            ),
        ] {
            assert_eq!(
                normalize_markdown_image(markdown_path, source).as_deref(),
                Some(expected),
                "{source}"
            );
        }
    }

    #[test]
    fn rejects_local_markdown_images_that_leave_the_root_or_use_a_scheme() {
        for source in [
            "../outside.png",
            "/etc/passwd",
            "C:\\secret.png",
            "file:///etc/passwd",
            "https://example.com/image.png",
            "%2Fetc%2Fpasswd",
            "..%2Foutside.png",
            "..%5Coutside.png",
            "%00.png",
            "%0Aoutside.png",
            "",
        ] {
            assert_eq!(
                normalize_markdown_image("README.md", source),
                None,
                "{source}"
            );
        }
    }

    #[test]
    fn parses_rfc4180_csv_and_tsv_with_ragged_rows() {
        let csv = parse_delimited(
            "name,notes,optional\r\nalpha,\"comma, quote \"\" and\r\nnewline\"\r\nbeta,plain,extra,missing\r\n",
            DelimitedKind::Csv,
            DelimitedBounds::new(10, 10),
        );
        assert_eq!(
            csv.rows(),
            &[
                vec![
                    "name".to_string(),
                    "notes".to_string(),
                    "optional".to_string()
                ],
                vec![
                    "alpha".to_string(),
                    "comma, quote \" and\nnewline".to_string(),
                ],
                vec![
                    "beta".to_string(),
                    "plain".to_string(),
                    "extra".to_string(),
                    "missing".to_string(),
                ],
            ]
        );
        assert_eq!(csv.total_rows(), 3);
        assert_eq!(csv.total_columns(), 4);
        assert!(!csv.is_truncated());

        let tsv = parse_delimited(
            "name\tnotes\nalpha\t\"tab\tand\nnewline\"\nbeta\t\"escaped \"\"quote\"\"\"\n",
            DelimitedKind::Tsv,
            DelimitedBounds::new(10, 10),
        );
        assert_eq!(
            tsv.rows(),
            &[
                vec!["name".to_string(), "notes".to_string()],
                vec!["alpha".to_string(), "tab\tand\nnewline".to_string()],
                vec!["beta".to_string(), "escaped \"quote\"".to_string()],
            ]
        );
        assert_eq!(tsv.total_rows(), 3);
        assert_eq!(tsv.total_columns(), 2);
    }

    #[test]
    fn delimited_parser_bounds_display_without_losing_total_counts() {
        let table = parse_delimited(
            "a,b,c,d\ne,f,g\nh,i,j,k\nl,m,n,o\n",
            DelimitedKind::Csv,
            DelimitedBounds::new(2, 2),
        );
        assert_eq!(
            table.rows(),
            &[
                vec!["a".to_string(), "b".to_string()],
                vec!["e".to_string(), "f".to_string()],
            ]
        );
        assert_eq!(table.total_rows(), 4);
        assert_eq!(table.total_columns(), 4);
        assert_eq!(table.displayed_columns(), 2);
        assert!(table.is_truncated());
    }

    #[test]
    fn heading_slug_and_anchor_lookup_resolve_real_readme_sections() {
        assert_eq!(
            super::github_heading_slug("What is Oxide?"),
            "what-is-oxide"
        );
        assert_eq!(
            super::github_heading_slug("Build from source"),
            "build-from-source"
        );
        assert_eq!(
            super::github_heading_slug("Linux: add the APT repository (Debian, Ubuntu)"),
            "linux-add-the-apt-repository-debian-ubuntu"
        );
        assert_eq!(
            super::github_heading_slug("🔄 Ciclo di vita"),
            "ciclo-di-vita"
        );

        let anchored_md =
            "<a id=\"ciclo-di-vita\"></a>\n\n## Sezione\n\n<a name='altro-anchor'></a>\n";
        let anchored_items = oxide_ui::widgets::markdown::split_local_markdown_items(anchored_md);
        let anchored_segments: Vec<_> = anchored_items.iter().map(|i| i.segment.clone()).collect();
        let anchored_ids = oxide_ui::widgets::markdown::markdown_segment_ids(&anchored_segments);
        assert!(
            super::find_markdown_heading(&anchored_items, &anchored_ids, "ciclo-di-vita").is_some()
        );
        assert!(
            super::find_markdown_heading(&anchored_items, &anchored_ids, "altro-anchor").is_some()
        );

        let readme = include_str!("../../../README.md");
        let items = oxide_ui::widgets::markdown::split_local_markdown_items(readme);
        let segments: Vec<_> = items.iter().map(|i| i.segment.clone()).collect();
        let ids = oxide_ui::widgets::markdown::markdown_segment_ids(&segments);

        let (links, _) = items
            .iter()
            .find_map(|item| item.centered_links.as_ref())
            .expect("README nav bar");
        for slug in links.iter().filter_map(|link| link.href.strip_prefix('#')) {
            assert!(
                super::find_markdown_heading(&items, &ids, slug).is_some(),
                "the README nav bar links to #{slug}, which has no heading"
            );
        }

        for (slug, expected_title) in [
            ("install", "Install"),
            ("features", "Features"),
            ("opening-an-unsigned-build", "Opening an unsigned build"),
            ("build-from-source", "Build from source"),
            ("contributing", "Contributing"),
        ] {
            let found = super::find_markdown_heading(&items, &ids, slug);
            assert!(found.is_some(), "missing heading for #{slug}");
            if let Some((_, _, title)) = found {
                assert_eq!(title, expected_title);
            }
        }
    }
}
