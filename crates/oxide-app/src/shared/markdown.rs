//! GitHub-flavored Markdown cleaning, image extraction with Lightbox preview,
//! label pills, and compact ISO relative time formatting.

use std::cell::RefCell;
use std::collections::{HashMap, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::base::text::{TextView as BaseTextView, TextViewStyle as BaseTextViewStyle};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::{MarkdownExtensions, TextViewState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ElementId, Entity, HighlightStyle, Hsla, ImageSource,
    InteractiveElement as _, IntoElement as _, ObjectFit, Overflow, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled as _, StyledImage as _,
    TestSupportExt as _, Window, div, img, px, rems, rgb,
};
use oxide_core::{LockExt as _, PullRequestLabel, SignedImage};

use super::images::{
    GithubImageCache, ImageEntry, is_github_image_url, open_image_lightbox,
    open_local_image_lightbox, request_cached_image, resolve_signed_url, retry_cached_image,
};
use super::loading::render_image_loading_placeholder;
use crate::assets::LucideIcon;
use crate::theme::{OxideTheme, mix_hsla};
use crate::workspace::model::WorkspaceModel;

/// Context needed to render GitHub Markdown with authenticated private images and external links.
#[derive(Clone)]
pub struct MarkdownContext<'a> {
    pub project_id: Option<u32>,
    pub signed_images: &'a [SignedImage],
    pub workspace_model: Entity<WorkspaceModel>,
    pub text_views: Option<Rc<RefCell<MarkdownViewCache>>>,
}

pub(crate) type ExternalLinkHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Image-loading and opening policy shared by GitHub Surfaces and local Code workspace previews.
pub(crate) struct MarkdownImageContext<'a> {
    project_id: Option<u32>,
    signed_images: &'a [SignedImage],
    workspace_model: Option<Entity<WorkspaceModel>>,
    on_open_external_link: ExternalLinkHandler,
}

impl<'a> MarkdownImageContext<'a> {
    fn github(context: &MarkdownContext<'a>) -> Self {
        let workspace_model = context.workspace_model.clone();
        let on_open_external_link = {
            let workspace_model = workspace_model.clone();
            Rc::new(move |url: String, window: &mut Window, cx: &mut App| {
                workspace_model.update(cx, |model, cx| model.open_external_link(&url, window, cx));
            })
        };
        Self {
            project_id: context.project_id,
            signed_images: context.signed_images,
            workspace_model: Some(workspace_model),
            on_open_external_link,
        }
    }

    pub(crate) fn local(
        project_id: Option<u32>,
        on_open_external_link: ExternalLinkHandler,
    ) -> Self {
        Self {
            project_id,
            signed_images: &[],
            workspace_model: None,
            on_open_external_link,
        }
    }
}

/// A cleaned Markdown segment: prose/blocks, an embedded image, or a local Mermaid fence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownSegment {
    Text(SharedString),
    Image { alt: String, url: String },
    Mermaid { source: String },
}

/// Optional HTML layout hints preserved for local Code workspace Markdown previews.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MarkdownImageHints {
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) centered: bool,
    pub(crate) link_href: Option<String>,
}

/// A link extracted from a centered HTML navigation bar (`<p align="center"><a href="...">...</a></p>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CenteredNavLink {
    pub(crate) label: String,
    pub(crate) href: String,
}

/// A local Markdown segment paired with optional HTML layout hints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalMarkdownItem {
    pub(crate) segment: MarkdownSegment,
    pub(crate) image_hints: MarkdownImageHints,
    pub(crate) centered_links: Option<(Vec<CenteredNavLink>, String)>,
}

/// Content-derived identity for a retained Markdown segment.
///
/// The occurrence distinguishes repeated identical segments without coupling unrelated segments
/// to their mutable positions in the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MarkdownSegmentId {
    kind: &'static str,
    content_hash: u64,
    occurrence: usize,
}

impl MarkdownSegmentId {
    pub(crate) fn key(self) -> String {
        format!(
            "{}:{:016x}:{}",
            self.kind, self.content_hash, self.occurrence
        )
    }

    pub(crate) fn occurrence(self) -> usize {
        self.occurrence
    }
}

pub(crate) fn markdown_segment_ids(segments: &[MarkdownSegment]) -> Vec<MarkdownSegmentId> {
    let mut occurrences = HashMap::new();
    segments
        .iter()
        .map(|segment| {
            let (kind, content) = match segment {
                MarkdownSegment::Text(markdown) => ("text", markdown.to_string()),
                MarkdownSegment::Image { alt, url } => ("image", format!("{alt}\0{url}")),
                MarkdownSegment::Mermaid { source } => ("mermaid", source.clone()),
            };
            let mut hasher = DefaultHasher::new();
            content.hash(&mut hasher);
            let content_hash = hasher.finish();
            let occurrence = occurrences.entry((kind, content_hash)).or_insert(0);
            let id = MarkdownSegmentId {
                kind,
                content_hash,
                occurrence: *occurrence,
            };
            *occurrence += 1;
            id
        })
        .collect()
}

/// A virtualizable top-level block of GitHub Markdown for `list(...)` rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlock {
    Text {
        markdown: SharedString,
        /// True for individual list items split from a contiguous list so
        /// adjacent list slots use tight vertical spacing.
        compact_gap: bool,
    },
    Image {
        alt: String,
        url: String,
    },
}

const MAX_MARKDOWN_VIEW_CACHE_ENTRIES: usize = 128;

/// Retained per-surface LRU cache of parsed [`TextViewState`] entities keyed by slot id.
///
/// Keeping [`TextViewState`] alive across virtualized `list(...)` scroll eviction prevents GPUI
/// from re-parsing Markdown and re-running tree-sitter syntax highlighting when items scroll back
/// into view.
#[derive(Default)]
pub struct MarkdownViewCache {
    entries: HashMap<SharedString, (SharedString, Entity<TextViewState>, u64)>,
    clock: u64,
}

impl MarkdownViewCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.clock = 0;
    }

    pub fn get(&self, key: &str) -> Option<Entity<TextViewState>> {
        self.entries.get(key).map(|(_, entity, _)| entity.clone())
    }

    pub fn get_or_create(
        &mut self,
        key: SharedString,
        markdown: &SharedString,
        cx: &mut App,
    ) -> Entity<TextViewState> {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some((cached_md, entity, last_used)) = self.entries.get_mut(&key) {
            *last_used = tick;
            if cached_md != markdown {
                *cached_md = markdown.clone();
                entity.update(cx, |state, cx| {
                    state.set_text(markdown.as_str(), cx);
                });
            }
            return entity.clone();
        }
        if self.entries.len() >= MAX_MARKDOWN_VIEW_CACHE_ENTRIES
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&lru_key);
        }
        let entity = cx.new(|cx| TextViewState::markdown(markdown.as_str(), cx));
        self.entries
            .insert(key, (markdown.clone(), entity.clone(), tick));
        entity
    }
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn decode_html_entities(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#0*39;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn is_https_url(url: &str) -> bool {
    !url.chars().any(|c| c.is_whitespace() || c.is_control())
        && url::Url::parse(url).is_ok_and(|parsed| parsed.scheme() == "https")
}

fn extract_attr(attrs: &str, name: &str) -> String {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut pos = 0;
    while let Some(idx) = lower.get(pos..).and_then(|s| s.find(&needle)) {
        let abs = pos + idx;
        let boundary_ok = abs == 0
            || lower
                .as_bytes()
                .get(abs - 1)
                .is_some_and(|b| b.is_ascii_whitespace());
        pos = abs + needle.len();
        if !boundary_ok {
            continue;
        }
        let rest = attrs.get(pos..).unwrap_or_default().trim_start();
        let val = if let Some(after_q) = rest.strip_prefix('"') {
            after_q.split('"').next().unwrap_or_default()
        } else if let Some(after_q) = rest.strip_prefix('\'') {
            after_q.split('\'').next().unwrap_or_default()
        } else {
            rest.split(|c: char| c.is_ascii_whitespace() || c == '>')
                .next()
                .unwrap_or_default()
        };
        return decode_html_entities(val);
    }
    String::new()
}

fn strip_html_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 4..].find("-->") {
            rest = &rest[start + 4 + end + 3..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_dependabot_trailer(src: &str) -> String {
    if let Some(idx) = src.find("\n---\nupdated-dependencies:") {
        let after = &src[idx + 5..];
        if let Some(end) = after.find("\n...\n") {
            let mut out = String::with_capacity(src.len());
            out.push_str(&src[..idx]);
            out.push('\n');
            out.push_str(&after[end + 5..]);
            return out;
        }
        return src[..idx].to_string();
    }
    src.to_string()
}

fn replace_relative_times(src: &str) -> String {
    let lower = src.to_ascii_lowercase();
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    while let Some(rel_start) = lower[pos..].find("<relative-time") {
        let start = pos + rel_start;
        out.push_str(&src[pos..start]);
        let after_open = &src[start..];
        let Some(tag_end) = after_open.find('>') else {
            out.push_str(after_open);
            return out;
        };
        let attrs = &after_open[14..tag_end];
        let iso = extract_attr(attrs, "datetime");
        let lower_after = &lower[start + tag_end + 1..];
        if let Some(close) = lower_after.find("</relative-time>") {
            let inner = &after_open[tag_end + 1..tag_end + 1 + close];
            if !iso.is_empty() {
                out.push_str(&format_relative_iso(&iso));
            } else {
                out.push_str(inner);
            }
            pos = start + tag_end + 1 + close + "</relative-time>".len();
        } else {
            out.push_str(&after_open[..tag_end + 1]);
            pos = start + tag_end + 1;
        }
    }
    out.push_str(&src[pos..]);
    out
}

fn is_local_image_candidate(url: &str) -> bool {
    !url.is_empty()
        && !url
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

fn replace_img_tags_with_markdown(src: &str, allow_local_images: bool) -> String {
    let lower = src.to_ascii_lowercase();
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    while let Some(rel_start) = lower[pos..].find("<img") {
        let start = pos + rel_start;
        let next_char = src.as_bytes().get(start + 4).copied();
        if !matches!(next_char, Some(b' ' | b'\t' | b'\n' | b'\r' | b'>')) {
            out.push_str(&src[pos..start + 4]);
            pos = start + 4;
            continue;
        }
        out.push_str(&src[pos..start]);
        let after = &src[start + 4..];
        let Some(end) = after.find('>') else {
            out.push_str(&src[start..]);
            return out;
        };
        let attrs = &after[..end];
        let url = extract_attr(attrs, "src");
        if is_https_url(&url) || (allow_local_images && is_local_image_candidate(&url)) {
            let alt = extract_attr(attrs, "alt").replace(['[', ']', '\n'], "");
            let safe_url = url.replace('(', "%28").replace(')', "%29");
            out.push_str(&format!("![{alt}]({safe_url})"));
        }
        pos = start + 4 + end + 1;
    }
    out.push_str(&src[pos..]);
    out
}

/// Normalizes line endings to `\n` and strips stray control characters that can
/// corrupt Markdown parsing or text shaping.
fn normalize_markdown_source(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

fn clean_markdown_source(src: &str, allow_local_images: bool) -> String {
    let normalized = normalize_markdown_source(src);
    let no_comments = strip_html_comments(&normalized);
    let no_dependabot = strip_dependabot_trailer(&no_comments);
    let with_times = replace_relative_times(&no_dependabot);
    let with_imgs = replace_img_tags_with_markdown(&with_times, allow_local_images);

    // Strip link reference definitions (`[vc]: https://...`) and prose `<br>` tags. Code fences
    // are data: in particular, Mermaid labels use `<br/>` for their own line breaks.
    let mut lines = Vec::new();
    let mut in_fence = false;
    for line in with_imgs.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            lines.push(line.to_string());
            continue;
        }
        if !in_fence
            && trimmed.starts_with('[')
            && !trimmed.starts_with("[^")
            && let Some(close) = trimmed.find("]:")
        {
            let after = trimmed[close + 2..].trim();
            if !after.is_empty() && !trimmed[1..close].contains('\n') {
                continue;
            }
        }
        let cleaned_line = if in_fence {
            line.to_string()
        } else {
            line.replace("<br>", "\n")
                .replace("<br/>", "\n")
                .replace("<br />", "\n")
        };
        lines.push(cleaned_line);
    }
    lines.join("\n")
}

fn linkify_mentions_in_line(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_code = false;
    let mut in_link_bracket = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            in_code = !in_code;
            out.push('`');
            i += 1;
            continue;
        }
        if !in_code {
            if bytes[i] == b'[' {
                in_link_bracket += 1;
            } else if bytes[i] == b']' && in_link_bracket > 0 {
                in_link_bracket -= 1;
            }
        }
        if !in_code && in_link_bracket == 0 && bytes[i] == b'@' {
            let prev_ok = i == 0
                || !matches!(
                    bytes[i - 1],
                    b'a'..=b'z'
                        | b'A'..=b'Z'
                        | b'0'..=b'9'
                        | b'_'
                        | b'.'
                        | b'+'
                        | b'-'
                        | b'@'
                        | b'/'
                        | b'`'
                );
            if prev_ok && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphanumeric() {
                let mut end = i + 2;
                while end < bytes.len() && end - (i + 1) < 39 {
                    let b = bytes[end];
                    if b.is_ascii_alphanumeric()
                        || (b == b'-'
                            && end + 1 < bytes.len()
                            && bytes[end + 1].is_ascii_alphanumeric())
                    {
                        end += 1;
                    } else {
                        break;
                    }
                }
                let next_ok = end == bytes.len()
                    || (!matches!(bytes[end], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'/')
                        && !(bytes[end] == b'.'
                            && bytes.get(end + 1).is_some_and(u8::is_ascii_alphanumeric)));
                if next_ok {
                    let login = &line[i + 1..end];
                    out.push_str(&format!("[@{login}](https://github.com/{login})"));
                    i = end;
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_markdown_image_with_link_at(
    text: &str,
    allow_local_images: bool,
) -> Option<(String, String, Option<String>, usize)> {
    // Matches `[![alt](img_url)](href)` or `![alt](img_url)`
    let (after_bang, linked) = if let Some(rest) = text.strip_prefix("[![") {
        (rest, true)
    } else {
        let rest = text.strip_prefix("![")?;
        (rest, false)
    };
    let close_alt = after_bang.find("](")?;
    if after_bang[..close_alt].contains('\n') {
        return None;
    }
    let alt = after_bang[..close_alt].to_string();
    let after_open_paren = &after_bang[close_alt + 2..];
    let close_paren = after_open_paren.find(')')?;
    let inside = after_open_paren[..close_paren].trim();
    let url = inside.split_whitespace().next().unwrap_or_default();
    if !is_https_url(url) && !(allow_local_images && is_local_image_candidate(url)) {
        return None;
    }
    let mut consumed = (if linked { 3 } else { 2 }) + close_alt + 2 + close_paren + 1;
    let mut link_href = None;
    if linked {
        let rest_after = &text[consumed..];
        if let Some(after_link_bracket) = rest_after.strip_prefix("](")
            && let Some(end_href) = after_link_bracket.find(')')
        {
            let href = after_link_bracket[..end_href]
                .split_whitespace()
                .next()
                .unwrap_or_default();
            if !href.is_empty() {
                link_href = Some(href.to_string());
            }
            consumed += 2 + end_href + 1;
        } else {
            return None;
        }
    }
    Some((alt, url.to_string(), link_href, consumed))
}

fn parse_markdown_image_at(
    text: &str,
    allow_local_images: bool,
) -> Option<(String, String, usize)> {
    let (alt, url, _, consumed) = parse_markdown_image_with_link_at(text, allow_local_images)?;
    Some((alt, url, consumed))
}

fn split_markdown_segments_with_policy(
    src: &str,
    allow_local_images: bool,
    allow_mermaid: bool,
) -> Vec<MarkdownSegment> {
    let cleaned = clean_markdown_source(src, allow_local_images);
    let mut segments: Vec<MarkdownSegment> = Vec::new();
    let mut text_buf = String::new();
    let mut in_fence = false;
    let mut mermaid_source: Option<String> = None;

    let flush_text = |buf: &mut String, out: &mut Vec<MarkdownSegment>| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            out.push(MarkdownSegment::Text(SharedString::from(
                trimmed.to_string(),
            )));
        }
        buf.clear();
    };

    for line in cleaned.split('\n') {
        let trimmed = line.trim_start();
        if let Some(source) = mermaid_source.as_mut() {
            if trimmed.starts_with("```") {
                let source = mermaid_source.take().unwrap_or_default();
                segments.push(MarkdownSegment::Mermaid {
                    source: source.trim().to_string(),
                });
            } else {
                source.push_str(line);
                source.push('\n');
            }
            continue;
        }
        if allow_mermaid
            && trimmed
                .strip_prefix("```")
                .is_some_and(|language| language.trim().eq_ignore_ascii_case("mermaid"))
        {
            flush_text(&mut text_buf, &mut segments);
            mermaid_source = Some(String::new());
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            text_buf.push_str(line);
            text_buf.push('\n');
            continue;
        }
        if in_fence {
            text_buf.push_str(line);
            text_buf.push('\n');
            continue;
        }

        let line_with_mentions = linkify_mentions_in_line(line);
        let mut idx = 0;
        let bytes = line_with_mentions.as_bytes();
        while idx < bytes.len() {
            if (bytes[idx] == b'!' || line_with_mentions[idx..].starts_with("[!["))
                && let Some((alt, url, consumed)) =
                    parse_markdown_image_at(&line_with_mentions[idx..], allow_local_images)
            {
                flush_text(&mut text_buf, &mut segments);
                segments.push(MarkdownSegment::Image { alt, url });
                idx += consumed;
                continue;
            }
            let ch = line_with_mentions[idx..].chars().next().unwrap_or(' ');
            text_buf.push(ch);
            idx += ch.len_utf8();
        }
        text_buf.push('\n');
    }
    if let Some(source) = mermaid_source {
        segments.push(MarkdownSegment::Mermaid {
            source: source.trim().to_string(),
        });
    }
    flush_text(&mut text_buf, &mut segments);
    segments
}

/// Cleans GitHub Markdown and splits out embedded HTTPS images as separate segments so they
/// can be fetched through Core and clicked to open in the Image Lightbox.
pub fn split_markdown_segments(src: &str) -> Vec<MarkdownSegment> {
    split_markdown_segments_with_policy(src, false, false)
}

/// Splits Code workspace Markdown into prose, image, and Mermaid segments, including local
/// references. Callers must resolve local paths through Core before reading them.
pub fn split_local_markdown_segments(src: &str) -> Vec<MarkdownSegment> {
    split_markdown_segments_with_policy(src, true, true)
}

fn parse_html_dimension(attrs: &str, name: &str) -> Option<u32> {
    let raw = extract_attr(attrs, name);
    let trimmed = raw.trim();
    let numeric = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
    let value = numeric.parse::<u32>().ok()?;
    (value > 0).then(|| value.clamp(16, 2048))
}

fn is_tag_name_boundary(byte: Option<u8>) -> bool {
    matches!(byte, Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'))
}

fn trim_edge_html_wrappers(mut chunk: &str) -> &str {
    loop {
        chunk = chunk.trim();
        let lower = chunk.to_ascii_lowercase();
        let mut stripped = false;
        for close_prefix in ["</p", "</div", "</a"] {
            if lower.starts_with(close_prefix)
                && is_tag_name_boundary(chunk.as_bytes().get(close_prefix.len()).copied())
                && let Some(end) = chunk.find('>')
            {
                chunk = &chunk[end + 1..];
                stripped = true;
                break;
            }
        }
        if stripped {
            continue;
        }
        if chunk.ends_with('>')
            && let Some(lt) = chunk.rfind('<')
        {
            let tag_lower = &lower[lt..];
            let is_open_wrapper = ["<p", "<div", "<a"].iter().any(|open_prefix| {
                tag_lower.starts_with(open_prefix)
                    && is_tag_name_boundary(chunk.as_bytes().get(lt + open_prefix.len()).copied())
            });
            if is_open_wrapper && (lt == 0 || chunk.as_bytes()[lt - 1].is_ascii_whitespace()) {
                chunk = &chunk[..lt];
                continue;
            }
        }
        break;
    }
    chunk.trim()
}

fn is_empty_html_wrapper_chunk(chunk: &str) -> bool {
    let mut rest = chunk.trim();
    if rest.is_empty() {
        return true;
    }
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let is_wrapper = ["<p", "</p", "<div", "</div", "<a", "</a"]
            .iter()
            .any(|prefix| {
                lower.starts_with(prefix)
                    && is_tag_name_boundary(rest.as_bytes().get(prefix.len()).copied())
            });
        if !is_wrapper {
            return false;
        }
        let Some(end) = rest.find('>') else {
            return false;
        };
        rest = rest[end + 1..].trim();
    }
    true
}

fn strip_trailing_open_anchor(buf: &mut String) -> (bool, Option<String>) {
    let trimmed_end = buf.trim_end();
    let lower = trimmed_end.to_ascii_lowercase();
    let Some(a_start) = lower.rfind("<a") else {
        return (false, None);
    };
    if !is_tag_name_boundary(trimmed_end.as_bytes().get(a_start + 2).copied()) {
        return (false, None);
    }
    let after_a = &trimmed_end[a_start..];
    let Some(gt) = after_a.find('>') else {
        return (false, None);
    };
    if gt + 1 == after_a.len() {
        let attrs = &after_a[2..gt];
        let href = extract_attr(attrs, "href");
        let href = (!href.trim().is_empty()).then(|| href.trim().to_string());
        buf.truncate(a_start);
        return (true, href);
    }
    (false, None)
}

fn parse_centered_html_link_bar(chunk: &str) -> Option<(Vec<CenteredNavLink>, String)> {
    let trimmed = chunk.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (open_prefix, close_tag) = if lower.starts_with("<p")
        && is_tag_name_boundary(trimmed.as_bytes().get(2).copied())
    {
        ("<p", "</p>")
    } else if lower.starts_with("<div") && is_tag_name_boundary(trimmed.as_bytes().get(4).copied())
    {
        ("<div", "</div>")
    } else {
        return None;
    };
    if !lower.ends_with(close_tag) {
        return None;
    }
    let open_end = trimmed.find('>')?;
    let attrs = &trimmed[open_prefix.len()..open_end];
    if !extract_attr(attrs, "align").eq_ignore_ascii_case("center") {
        return None;
    }
    let inner = &trimmed[open_end + 1..trimmed.len() - close_tag.len()];
    let mut rest = inner.trim();
    if rest.is_empty() {
        return None;
    }
    let mut links = Vec::new();
    let mut separator: Option<String> = None;
    while !rest.is_empty() {
        let rest_lower = rest.to_ascii_lowercase();
        let a_rel = rest_lower.find("<a")?;
        let between = rest[..a_rel].trim();
        if !between.is_empty() {
            if links.is_empty() {
                return None;
            }
            if !between
                .chars()
                .all(|ch| matches!(ch, '·' | '•' | '|' | '/' | '-') || ch.is_whitespace())
            {
                return None;
            }
            if separator.is_none() {
                separator = Some(between.to_string());
            }
        }
        if !is_tag_name_boundary(rest.as_bytes().get(a_rel + 2).copied()) {
            return None;
        }
        let after_open = &rest[a_rel + 2..];
        let open_gt = after_open.find('>')?;
        let a_attrs = &after_open[..open_gt];
        let href = extract_attr(a_attrs, "href");
        if href.trim().is_empty() {
            return None;
        }
        let after_gt = &after_open[open_gt + 1..];
        let close_rel = after_gt.to_ascii_lowercase().find("</a>")?;
        let mut label = after_gt[..close_rel].trim();
        // The bar draws every link alike, so bold around a whole label is dropped.
        if let Some(bold) = label
            .strip_prefix("<strong>")
            .and_then(|label| label.strip_suffix("</strong>"))
        {
            label = bold.trim();
        }
        let label = decode_html_entities(label);
        if label.is_empty() || label.contains('<') {
            return None;
        }
        links.push(CenteredNavLink {
            label,
            href: href.trim().to_string(),
        });
        rest = after_gt[close_rel + 4..].trim();
    }
    if links.is_empty() {
        return None;
    }
    Some((links, separator.unwrap_or_else(|| "·".to_string())))
}

fn clean_local_markdown_source_preserving_imgs(src: &str) -> String {
    let normalized = normalize_markdown_source(src);
    let no_comments = strip_html_comments(&normalized);
    let no_dependabot = strip_dependabot_trailer(&no_comments);
    let with_times = replace_relative_times(&no_dependabot);

    let mut lines = Vec::new();
    let mut in_fence = false;
    for line in with_times.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            lines.push(line.to_string());
            continue;
        }
        if !in_fence
            && trimmed.starts_with('[')
            && !trimmed.starts_with("[^")
            && let Some(close) = trimmed.find("]:")
        {
            let after = trimmed[close + 2..].trim();
            if !after.is_empty() && !trimmed[1..close].contains('\n') {
                continue;
            }
        }
        let cleaned_line = if in_fence {
            line.to_string()
        } else {
            line.replace("<br>", "\n")
                .replace("<br/>", "\n")
                .replace("<br />", "\n")
        };
        lines.push(cleaned_line);
    }
    lines.join("\n")
}

/// Splits Code workspace Markdown into segments while preserving HTML image size and center-alignment
/// hints (e.g. `<p align="center"><img width="128" height="128" .../></p>`).
pub(crate) fn split_local_markdown_items(src: &str) -> Vec<LocalMarkdownItem> {
    let cleaned = clean_local_markdown_source_preserving_imgs(src);
    let mut items: Vec<LocalMarkdownItem> = Vec::new();
    let mut text_buf = String::new();
    let mut in_fence = false;
    let mut mermaid_source: Option<String> = None;
    let mut center_stack: Vec<bool> = Vec::new();
    let mut center_depth = 0usize;

    let flush_text = |buf: &mut String, out: &mut Vec<LocalMarkdownItem>| {
        let trimmed = trim_edge_html_wrappers(buf);
        if !trimmed.is_empty() && !is_empty_html_wrapper_chunk(trimmed) {
            let centered_links = parse_centered_html_link_bar(trimmed);
            out.push(LocalMarkdownItem {
                segment: MarkdownSegment::Text(SharedString::from(trimmed.to_string())),
                image_hints: MarkdownImageHints::default(),
                centered_links,
            });
        }
        buf.clear();
    };

    for line in cleaned.split('\n') {
        let trimmed = line.trim_start();
        if let Some(source) = mermaid_source.as_mut() {
            if trimmed.starts_with("```") {
                let source = mermaid_source.take().unwrap_or_default();
                items.push(LocalMarkdownItem {
                    segment: MarkdownSegment::Mermaid {
                        source: source.trim().to_string(),
                    },
                    image_hints: MarkdownImageHints::default(),
                    centered_links: None,
                });
            } else {
                source.push_str(line);
                source.push('\n');
            }
            continue;
        }
        if trimmed
            .strip_prefix("```")
            .is_some_and(|language| language.trim().eq_ignore_ascii_case("mermaid"))
        {
            flush_text(&mut text_buf, &mut items);
            mermaid_source = Some(String::new());
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            text_buf.push_str(line);
            text_buf.push('\n');
            continue;
        }
        if in_fence {
            text_buf.push_str(line);
            text_buf.push('\n');
            continue;
        }

        let line_with_mentions = linkify_mentions_in_line(line);
        let lower_line = line_with_mentions.to_ascii_lowercase();
        let bytes = line_with_mentions.as_bytes();
        let mut idx = 0;
        let mut skip_next_close_anchor = false;

        while idx < bytes.len() {
            if bytes[idx] == b'<' {
                let rest_lower = &lower_line[idx..];
                let rest_raw = &line_with_mentions[idx..];
                if rest_lower.starts_with("<img")
                    && is_tag_name_boundary(bytes.get(idx + 4).copied())
                    && let Some(end) = rest_raw[4..].find('>')
                {
                    let attrs = &rest_raw[4..4 + end];
                    let url = extract_attr(attrs, "src");
                    if is_https_url(&url) || is_local_image_candidate(&url) {
                        let alt = extract_attr(attrs, "alt").replace(['[', ']', '\n'], "");
                        let width = parse_html_dimension(attrs, "width");
                        let height = parse_html_dimension(attrs, "height");
                        let (stripped_anchor, link_href) =
                            strip_trailing_open_anchor(&mut text_buf);
                        if stripped_anchor {
                            skip_next_close_anchor = true;
                        }
                        flush_text(&mut text_buf, &mut items);
                        items.push(LocalMarkdownItem {
                            segment: MarkdownSegment::Image { alt, url },
                            image_hints: MarkdownImageHints {
                                width,
                                height,
                                centered: center_depth > 0,
                                link_href,
                            },
                            centered_links: None,
                        });
                        idx += 4 + end + 1;
                        continue;
                    }
                }
                if skip_next_close_anchor
                    && rest_lower.starts_with("</a")
                    && is_tag_name_boundary(bytes.get(idx + 3).copied())
                    && let Some(end) = rest_raw[3..].find('>')
                {
                    skip_next_close_anchor = false;
                    idx += 3 + end + 1;
                    continue;
                }
                for open_tag in ["<p", "<div"] {
                    if rest_lower.starts_with(open_tag)
                        && is_tag_name_boundary(bytes.get(idx + open_tag.len()).copied())
                        && let Some(end) = rest_raw[open_tag.len()..].find('>')
                    {
                        let attrs = &rest_raw[open_tag.len()..open_tag.len() + end];
                        let is_centered =
                            extract_attr(attrs, "align").eq_ignore_ascii_case("center");
                        if is_centered && center_depth == 0 {
                            flush_text(&mut text_buf, &mut items);
                        }
                        center_stack.push(is_centered);
                        if is_centered {
                            center_depth += 1;
                        }
                        break;
                    }
                }
                let mut flushed_centered_close = false;
                for close_tag in ["</p", "</div"] {
                    if rest_lower.starts_with(close_tag)
                        && is_tag_name_boundary(bytes.get(idx + close_tag.len()).copied())
                    {
                        if let Some(was_centered) = center_stack.pop()
                            && was_centered
                        {
                            center_depth = center_depth.saturating_sub(1);
                            if center_depth == 0
                                && let Some(end) = rest_raw[close_tag.len()..].find('>')
                            {
                                text_buf.push_str(&rest_raw[..close_tag.len() + end + 1]);
                                idx += close_tag.len() + end + 1;
                                flush_text(&mut text_buf, &mut items);
                                flushed_centered_close = true;
                            }
                        }
                        break;
                    }
                }
                if flushed_centered_close {
                    continue;
                }
            }

            if (bytes[idx] == b'!' || line_with_mentions[idx..].starts_with("[!["))
                && let Some((alt, url, link_href, consumed)) =
                    parse_markdown_image_with_link_at(&line_with_mentions[idx..], true)
            {
                flush_text(&mut text_buf, &mut items);
                items.push(LocalMarkdownItem {
                    segment: MarkdownSegment::Image { alt, url },
                    image_hints: MarkdownImageHints {
                        width: None,
                        height: None,
                        centered: center_depth > 0,
                        link_href,
                    },
                    centered_links: None,
                });
                idx += consumed;
                continue;
            }
            let ch = line_with_mentions[idx..].chars().next().unwrap_or(' ');
            text_buf.push(ch);
            idx += ch.len_utf8();
        }
        text_buf.push('\n');
    }
    if let Some(source) = mermaid_source {
        items.push(LocalMarkdownItem {
            segment: MarkdownSegment::Mermaid {
                source: source.trim().to_string(),
            },
            image_hints: MarkdownImageHints::default(),
            centered_links: None,
        });
    }
    flush_text(&mut text_buf, &mut items);
    items
}

const MAX_MARKDOWN_CACHE_ENTRIES: usize = 1024;

struct MarkdownSegmentCache {
    entries: HashMap<String, (Arc<[MarkdownSegment]>, u64)>,
    clock: u64,
}

impl MarkdownSegmentCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    fn get(&mut self, key: &str) -> Option<Arc<[MarkdownSegment]>> {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        let (segments, last_used) = self.entries.get_mut(key)?;
        *last_used = tick;
        Some(Arc::clone(segments))
    }

    fn insert(&mut self, key: String, segments: Arc<[MarkdownSegment]>) {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some((existing, last_used)) = self.entries.get_mut(&key) {
            *existing = segments;
            *last_used = tick;
            return;
        }
        if self.entries.len() >= MAX_MARKDOWN_CACHE_ENTRIES
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&lru_key);
        }
        self.entries.insert(key, (segments, tick));
    }
}

fn cached_segments_with(
    cache: &Mutex<MarkdownSegmentCache>,
    source: &str,
    split: fn(&str) -> Vec<MarkdownSegment>,
) -> Arc<[MarkdownSegment]> {
    if let Some(hit) = cache.lock_recover().get(source) {
        return hit;
    }
    let segments: Arc<[MarkdownSegment]> = Arc::from(split(source));
    cache
        .lock_recover()
        .insert(source.to_string(), Arc::clone(&segments));
    segments
}

fn cached_markdown_segments(trimmed: &str) -> Arc<[MarkdownSegment]> {
    // `<relative-time>` renders relative to wall-clock `now`, so bypass the static segment cache.
    if contains_ascii_ignore_case(trimmed, "<relative-time") {
        return Arc::from(split_markdown_segments(trimmed));
    }
    static CACHE: OnceLock<Mutex<MarkdownSegmentCache>> = OnceLock::new();
    cached_segments_with(
        CACHE.get_or_init(|| Mutex::new(MarkdownSegmentCache::new())),
        trimmed,
        split_markdown_segments,
    )
}

/// Returns cached Code workspace segments; local paths remain unresolved until Core reads them.
pub fn cached_local_markdown_segments(source: &str) -> Arc<[MarkdownSegment]> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Arc::from([]);
    }
    static CACHE: OnceLock<Mutex<MarkdownSegmentCache>> = OnceLock::new();
    cached_segments_with(
        CACHE.get_or_init(|| Mutex::new(MarkdownSegmentCache::new())),
        trimmed,
        split_local_markdown_segments,
    )
}

struct LocalMarkdownItemCache {
    entries: HashMap<String, (Arc<[LocalMarkdownItem]>, u64)>,
    clock: u64,
}

impl LocalMarkdownItemCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    fn get(&mut self, key: &str) -> Option<Arc<[LocalMarkdownItem]>> {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        let (items, last_used) = self.entries.get_mut(key)?;
        *last_used = tick;
        Some(Arc::clone(items))
    }

    fn insert(&mut self, key: String, items: Arc<[LocalMarkdownItem]>) {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some((existing, last_used)) = self.entries.get_mut(&key) {
            *existing = items;
            *last_used = tick;
            return;
        }
        if self.entries.len() >= MAX_MARKDOWN_CACHE_ENTRIES
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&lru_key);
        }
        self.entries.insert(key, (items, tick));
    }
}

/// Returns cached local Code workspace Markdown items with HTML image size and alignment hints.
pub(crate) fn cached_local_markdown_items(source: &str) -> Arc<[LocalMarkdownItem]> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Arc::from([]);
    }
    static CACHE: OnceLock<Mutex<LocalMarkdownItemCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(LocalMarkdownItemCache::new()));
    if let Some(hit) = cache.lock_recover().get(trimmed) {
        return hit;
    }
    let items: Arc<[LocalMarkdownItem]> = Arc::from(split_local_markdown_items(trimmed));
    cache
        .lock_recover()
        .insert(trimmed.to_string(), Arc::clone(&items));
    items
}

fn parse_fence_open(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let ch = *bytes.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = bytes.iter().take_while(|&&b| b == ch).count();
    if len < 3 {
        return None;
    }
    if ch == b'`' && trimmed[len..].contains('`') {
        return None;
    }
    Some((ch, len))
}

fn is_fence_close(line: &str, fence_ch: u8, fence_len: usize) -> bool {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let count = bytes.iter().take_while(|&&b| b == fence_ch).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

fn is_atx_heading(line: &str) -> bool {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if indent > 3 {
        return false;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes)
        && trimmed
            .as_bytes()
            .get(hashes)
            .is_some_and(|&b| b == b' ' || b == b'\t')
}

fn is_setext_underline(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let indent = line.len() - line.trim_start().len();
    if indent > 3 {
        return false;
    }
    let first = trimmed.as_bytes()[0];
    (first == b'=' || first == b'-') && trimmed.bytes().all(|b| b == first)
}

fn is_thematic_break(line: &str) -> bool {
    let trimmed = line.trim();
    let indent = line.len() - line.trim_start().len();
    if indent > 3 || trimmed.is_empty() {
        return false;
    }
    let first = trimmed.as_bytes()[0];
    if first != b'-' && first != b'*' && first != b'_' {
        return false;
    }
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == first {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

fn is_blockquote_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    indent <= 3 && trimmed.starts_with('>')
}

fn is_table_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains('|') && (trimmed.starts_with('|') || trimmed.ends_with('|'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopListKind {
    Unordered,
    Ordered { num: u32, sep: char },
}

fn parse_top_list_marker(line: &str) -> Option<(TopListKind, usize)> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if indent > 1 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if let Some(&first) = bytes.first()
        && (first == b'-' || first == b'*' || first == b'+')
        && bytes.get(1).is_some_and(|&b| b == b' ' || b == b'\t')
    {
        return Some((TopListKind::Unordered, indent + 2));
    }
    let digits_len = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits_len)
        && let Some(&sep) = bytes.get(digits_len)
        && (sep == b'.' || sep == b')')
        && bytes
            .get(digits_len + 1)
            .is_some_and(|&b| b == b' ' || b == b'\t')
        && let Ok(num) = trimmed[..digits_len].parse::<u32>()
    {
        return Some((
            TopListKind::Ordered {
                num,
                sep: sep as char,
            },
            indent + digits_len + 2,
        ));
    }
    None
}

fn is_indented_continuation(line: &str) -> bool {
    line.starts_with("  ") || line.starts_with('\t')
}

fn is_ref_link_definition(line: &str) -> bool {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    if indent > 3 || !trimmed.starts_with('[') || trimmed.starts_with("[^") {
        return false;
    }
    let Some(close_bracket) = trimmed[1..].find("]:") else {
        return false;
    };
    let label = &trimmed[1..1 + close_bracket];
    !label.is_empty()
        && !label.contains('[')
        && !label.contains(']')
        && !trimmed[1 + close_bracket + 2..].trim().is_empty()
}

fn extract_ref_link_definitions(chunk: &str, ref_defs: &mut Vec<String>) -> String {
    let mut kept = Vec::new();
    let mut in_fence: Option<(u8, usize)> = None;
    for line in chunk.lines() {
        if let Some((fch, flen)) = in_fence {
            if is_fence_close(line, fch, flen) {
                in_fence = None;
            }
            kept.push(line);
            continue;
        }
        if let Some(fence) = parse_fence_open(line) {
            in_fence = Some(fence);
            kept.push(line);
            continue;
        }
        if is_ref_link_definition(line) {
            ref_defs.push(line.trim().to_string());
        } else {
            kept.push(line);
        }
    }
    kept.join("\n")
}

fn split_text_chunk_into_blocks(
    chunk: &str,
    ref_defs_block: Option<&str>,
    out: &mut Vec<MarkdownBlock>,
) {
    let content_lines: Vec<&str> = chunk.lines().collect();
    if content_lines.is_empty() {
        return;
    }

    let mut raw_blocks: Vec<(String, bool)> = Vec::new();
    let mut i = 0usize;
    let mut ordered_next: Option<u32> = None;

    while i < content_lines.len() {
        let line = content_lines[i];
        if line.trim().is_empty() {
            i += 1;
            if content_lines
                .get(i)
                .is_some_and(|next| next.trim().is_empty())
            {
                ordered_next = None;
            }
            continue;
        }

        // 1. Fenced code block
        if let Some((fch, flen)) = parse_fence_open(line) {
            ordered_next = None;
            let start = i;
            i += 1;
            while i < content_lines.len() {
                if is_fence_close(content_lines[i], fch, flen) {
                    i += 1;
                    break;
                }
                i += 1;
            }
            raw_blocks.push((content_lines[start..i].join("\n"), false));
            continue;
        }

        // 2. ATX heading or thematic break
        if is_atx_heading(line) || is_thematic_break(line) {
            ordered_next = None;
            raw_blocks.push((line.to_string(), false));
            i += 1;
            continue;
        }

        // 3. Blockquote
        if is_blockquote_line(line) {
            ordered_next = None;
            let start = i;
            i += 1;
            while i < content_lines.len() {
                let next = content_lines[i];
                if next.trim().is_empty() {
                    break;
                }
                if is_blockquote_line(next)
                    || (!is_atx_heading(next)
                        && !is_thematic_break(next)
                        && parse_fence_open(next).is_none()
                        && parse_top_list_marker(next).is_none())
                {
                    i += 1;
                } else {
                    break;
                }
            }
            raw_blocks.push((content_lines[start..i].join("\n"), false));
            continue;
        }

        // 4. Table
        if is_table_line(line) && content_lines.get(i + 1).is_some_and(|n| is_table_line(n)) {
            ordered_next = None;
            let start = i;
            i += 1;
            while i < content_lines.len() && is_table_line(content_lines[i]) {
                i += 1;
            }
            raw_blocks.push((content_lines[start..i].join("\n"), false));
            continue;
        }

        // 5. List item (top-level item + any indented continuations / nested sub-items)
        if let Some((kind, marker_end)) = parse_top_list_marker(line) {
            let start = i;
            i += 1;
            let mut item_fence: Option<(u8, usize)> = None;
            while i < content_lines.len() {
                let next = content_lines[i];
                if let Some((fch, flen)) = item_fence {
                    i += 1;
                    if is_fence_close(next.trim_start(), fch, flen) {
                        item_fence = None;
                    }
                    continue;
                }
                if next.trim().is_empty() {
                    // Keep blank lines inside the item only if followed by an indented line.
                    let mut peek = i + 1;
                    while peek < content_lines.len() && content_lines[peek].trim().is_empty() {
                        peek += 1;
                    }
                    if peek < content_lines.len() && is_indented_continuation(content_lines[peek]) {
                        i = peek;
                        continue;
                    }
                    break;
                }
                if is_indented_continuation(next) {
                    if let Some(fence) = parse_fence_open(next.trim_start()) {
                        item_fence = Some(fence);
                    }
                    i += 1;
                    continue;
                }
                if parse_top_list_marker(next).is_some()
                    || is_atx_heading(next)
                    || is_thematic_break(next)
                    || is_blockquote_line(next)
                    || parse_fence_open(next).is_some()
                {
                    break;
                }
                // Lazy continuation line of the current list item.
                i += 1;
            }

            let mut item_text = match kind {
                TopListKind::Unordered => {
                    ordered_next = None;
                    content_lines[start..i].join("\n")
                }
                TopListKind::Ordered { num, sep } => {
                    let actual_num = ordered_next.unwrap_or(num);
                    ordered_next = Some(actual_num.saturating_add(1));
                    let first_line = content_lines[start];
                    let indent_len = first_line.len() - first_line.trim_start().len();
                    let rest = first_line.get(marker_end..).unwrap_or_default();
                    let mut rewritten = format!(
                        "{}{}{} {}",
                        &first_line[..indent_len],
                        actual_num,
                        sep,
                        rest
                    );
                    for &cont in &content_lines[start + 1..i] {
                        rewritten.push('\n');
                        rewritten.push_str(cont);
                    }
                    rewritten
                }
            };
            if let Some(defs) = ref_defs_block
                && item_text.contains('[')
            {
                item_text.push_str("\n\n");
                item_text.push_str(defs);
            }
            raw_blocks.push((item_text, true));
            continue;
        }

        // 6. Paragraph (or Setext heading)
        ordered_next = None;
        let start = i;
        i += 1;
        if i < content_lines.len() && is_setext_underline(content_lines[i]) {
            i += 1;
            raw_blocks.push((content_lines[start..i].join("\n"), false));
            continue;
        }
        while i < content_lines.len() {
            let next = content_lines[i];
            if next.trim().is_empty()
                || parse_fence_open(next).is_some()
                || is_atx_heading(next)
                || is_thematic_break(next)
                || is_blockquote_line(next)
                || parse_top_list_marker(next).is_some()
                || (is_table_line(next)
                    && content_lines.get(i + 1).is_some_and(|n| is_table_line(n)))
            {
                break;
            }
            i += 1;
        }
        let mut para = content_lines[start..i].join("\n");
        if let Some(defs) = ref_defs_block
            && para.contains('[')
        {
            para.push_str("\n\n");
            para.push_str(defs);
        }
        raw_blocks.push((para, false));
    }

    for (text, compact_gap) in raw_blocks {
        if !text.trim().is_empty() {
            out.push(MarkdownBlock::Text {
                markdown: SharedString::from(text),
                compact_gap,
            });
        }
    }
}

/// Cleans GitHub Markdown and splits it into virtualizable top-level blocks and images.
pub fn split_markdown_blocks(src: &str) -> Vec<MarkdownBlock> {
    let segments = split_markdown_segments(src);
    let mut ref_defs = Vec::new();
    let stripped: Vec<MarkdownSegment> = segments
        .into_iter()
        .map(|seg| match seg {
            MarkdownSegment::Text(chunk) => MarkdownSegment::Text(SharedString::from(
                extract_ref_link_definitions(chunk.as_ref(), &mut ref_defs),
            )),
            segment @ MarkdownSegment::Image { .. } | segment @ MarkdownSegment::Mermaid { .. } => {
                segment
            }
        })
        .collect();
    let ref_defs_block = (!ref_defs.is_empty()).then(|| ref_defs.join("\n"));

    let mut blocks = Vec::with_capacity(stripped.len() * 2);
    for segment in stripped {
        match segment {
            MarkdownSegment::Text(chunk) => {
                split_text_chunk_into_blocks(chunk.as_ref(), ref_defs_block.as_deref(), &mut blocks)
            }
            MarkdownSegment::Image { alt, url } => blocks.push(MarkdownBlock::Image { alt, url }),
            MarkdownSegment::Mermaid { source } => split_text_chunk_into_blocks(
                &format!("```mermaid\n{source}\n```"),
                ref_defs_block.as_deref(),
                &mut blocks,
            ),
        }
    }
    blocks
}

struct MarkdownBlockCache {
    entries: HashMap<String, (Arc<[MarkdownBlock]>, u64)>,
    clock: u64,
}

impl MarkdownBlockCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    fn get(&mut self, key: &str) -> Option<Arc<[MarkdownBlock]>> {
        let (blocks, last_used) = self.entries.get_mut(key)?;
        self.clock = self.clock.wrapping_add(1);
        *last_used = self.clock;
        Some(Arc::clone(blocks))
    }

    fn insert(&mut self, key: String, blocks: Arc<[MarkdownBlock]>) {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        if let Some((existing, last_used)) = self.entries.get_mut(&key) {
            *existing = blocks;
            *last_used = tick;
            return;
        }
        if self.entries.len() >= MAX_MARKDOWN_CACHE_ENTRIES
            && let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&lru_key);
        }
        self.entries.insert(key, (blocks, tick));
    }
}

/// Returns cached virtualizable Markdown blocks for `body`.
pub fn cached_markdown_blocks(body: &str) -> Arc<[MarkdownBlock]> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Arc::from([]);
    }
    if contains_ascii_ignore_case(trimmed, "<relative-time") {
        return Arc::from(split_markdown_blocks(trimmed));
    }
    static CACHE: OnceLock<Mutex<MarkdownBlockCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(MarkdownBlockCache::new()));
    if let Some(hit) = cache.lock_recover().get(trimmed) {
        return hit;
    }
    let blocks: Arc<[MarkdownBlock]> = Arc::from(split_markdown_blocks(trimmed));
    cache
        .lock_recover()
        .insert(trimmed.to_string(), Arc::clone(&blocks));
    blocks
}

/// The theme colors the component `TextView` would apply, on the base style.
///
/// The component `TextViewStyle` cannot refine headings beyond their size, so Markdown that needs
/// GitHub's rule under headings renders through the base `TextView` with this style.
/// Copied from the private `base_text_view_style` in gpui-component 0.13.0 (`src/text/mod.rs`):
/// compare the two when upgrading it.
fn themed_text_view_style(cx: &App) -> BaseTextViewStyle {
    let theme = cx.theme();
    let corners = StyleRefinement::default().rounded(theme.semantic_tokens().radius.md);
    let table_head = StyleRefinement::default()
        .bg(theme.table_head)
        .text_color(theme.table_head_foreground);

    BaseTextViewStyle::default()
        .with_foreground(theme.foreground)
        .with_muted_foreground(theme.muted_foreground)
        .with_link(theme.link)
        .with_link_hover(theme.link_hover)
        .with_selection(theme.selection)
        .with_code_background(theme.muted)
        .with_border(theme.border)
        .with_code_block(corners.clone())
        .with_table(corners)
        .with_table_head(table_head)
        .with_table_row_hover(theme.table_hover)
        .with_inline_code(HighlightStyle {
            background_color: Some(theme.accent),
            ..Default::default()
        })
        .with_dark(theme.is_dark())
}

/// Sizes a heading and, like GitHub, draws a rule under levels 1 and 2.
fn heading_style(level: u8, size: Pixels, rule: Hsla) -> StyleRefinement {
    let heading = StyleRefinement::default().text_size(size);
    if level > 2 {
        return heading;
    }
    heading
        .border_b_1()
        .border_color(rule)
        .pb(px(4.0))
        .mb(px(8.0))
}

/// Style for GitHub Markdown in issues and pull requests.
fn github_markdown_text_view_style(cx: &App) -> BaseTextViewStyle {
    let base_font = px(14.0);
    let rule = cx.theme().border;

    themed_text_view_style(cx)
        .with_paragraph_gap(rems(0.45))
        .with_heading(move |level| {
            let scale = match level {
                1 => 1.2,
                2 => 1.12,
                _ => 1.04,
            };
            let heading = heading_style(level, base_font * scale, rule);
            // Each top-level block renders on its own here, so headings need their own top room.
            if level > 2 {
                heading
            } else {
                heading.mt(px(8.0))
            }
        })
}

/// Obsidian-inspired reading typography and surface styles for Code workspace Markdown previews.
pub(crate) fn obsidian_markdown_text_view_style(cx: &App) -> BaseTextViewStyle {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let base_font = px(15.0);
    let rule = palette.border;

    let mut code_block = StyleRefinement::default()
        .bg(palette.surface)
        .border_1()
        .border_color(palette.border)
        .rounded(theme.radius_lg)
        .p_3()
        .text_size(px(13.0));
    code_block.overflow.x = Some(Overflow::Scroll);

    let mut table = StyleRefinement::default()
        .rounded(theme.radius)
        .border_1()
        .border_color(palette.border);
    table.overflow.x = Some(Overflow::Scroll);

    let table_head = StyleRefinement::default()
        .bg(palette.surface)
        .text_color(palette.text_bright)
        .font_semibold();

    let table_cell = StyleRefinement::default().px_3().py_2();

    themed_text_view_style(cx)
        .with_paragraph_gap(rems(0.85))
        .with_heading(move |level| {
            let scale = match level {
                1 => 1.85,
                2 => 1.45,
                3 => 1.22,
                4 => 1.08,
                5 => 1.0,
                _ => 0.92,
            };
            heading_style(level, base_font * scale, rule)
        })
        .with_code_block(code_block)
        .with_table(table)
        .with_table_head(table_head)
        .with_table_cell(table_cell)
        .with_dark(theme.is_dark() || palette.is_dark)
}

pub(crate) fn obsidian_inline_code_style(cx: &App) -> StyleRefinement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    StyleRefinement::default()
        .font_family(theme.mono_font_family.clone())
        .text_size(px(13.0))
        .bg(if palette.is_dark {
            palette.surface
        } else {
            palette.elevated
        })
        .border_1()
        .border_color(palette.border)
        .rounded(px(4.0))
        .px(px(5.0))
        .py(px(1.0))
        .text_color(palette.text_bright)
}

pub(crate) fn obsidian_blockquote_style(cx: &App) -> StyleRefinement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    StyleRefinement::default()
        .border_l(px(3.0))
        .border_color(palette.border_focused)
        .bg(palette.tint(palette.surface, 0.55))
        .rounded_r(theme.radius)
        .py_2()
        .pl_4()
        .pr_3()
        .text_color(palette.text_muted)
}

pub(crate) fn obsidian_list_style(cx: &App) -> StyleRefinement {
    let palette = OxideTheme::read(cx).palette;
    StyleRefinement::default().text_color(palette.text_muted)
}

#[derive(Clone, Copy)]
enum CalloutTone {
    Accent,
    Success,
    Hint,
    Warning,
    Error,
}

#[derive(Clone)]
enum CalloutIcon {
    Builtin(IconName),
    Extra(LucideIcon),
}

fn callout_surface(
    title: &'static str,
    tone: CalloutTone,
    icon: CalloutIcon,
    cx: &App,
) -> gpui_kit::Div {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let accent = match tone {
        CalloutTone::Accent => palette.text_accent,
        CalloutTone::Success => palette.success,
        CalloutTone::Hint => palette.hint,
        CalloutTone::Warning => palette.warning,
        CalloutTone::Error => palette.error,
    };
    let icon_el = match icon {
        CalloutIcon::Builtin(name) => Icon::new(name).xsmall().text_color(accent),
        CalloutIcon::Extra(name) => Icon::new(name).xsmall().text_color(accent),
    };
    let tint_alpha = if palette.is_dark { 0.11 } else { 0.08 };
    v_flex()
        .w_full()
        .min_w_0()
        .px_4()
        .py_3()
        .rounded_r(theme.radius)
        .border_l(px(3.0))
        .border_color(accent)
        .bg(palette.tint(accent, tint_alpha))
        .text_color(palette.text)
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .pb_1p5()
                .text_xs()
                .font_semibold()
                .text_color(accent)
                .child(icon_el)
                .child(title),
        )
}

/// Cached Obsidian / GitHub callout extensions for Code workspace Markdown previews.
pub(crate) fn obsidian_markdown_extensions() -> MarkdownExtensions {
    static EXTENSIONS: OnceLock<MarkdownExtensions> = OnceLock::new();
    EXTENSIONS
        .get_or_init(|| {
            let callouts: [(&str, &str, CalloutTone, CalloutIcon); 13] = [
                (
                    "note",
                    "Note",
                    CalloutTone::Accent,
                    CalloutIcon::Builtin(IconName::Info),
                ),
                (
                    "info",
                    "Info",
                    CalloutTone::Accent,
                    CalloutIcon::Builtin(IconName::Info),
                ),
                (
                    "tip",
                    "Tip",
                    CalloutTone::Success,
                    CalloutIcon::Extra(LucideIcon::Check),
                ),
                (
                    "hint",
                    "Hint",
                    CalloutTone::Success,
                    CalloutIcon::Extra(LucideIcon::Check),
                ),
                (
                    "success",
                    "Success",
                    CalloutTone::Success,
                    CalloutIcon::Extra(LucideIcon::Check),
                ),
                (
                    "important",
                    "Important",
                    CalloutTone::Hint,
                    CalloutIcon::Extra(LucideIcon::MessageSquareWarning),
                ),
                (
                    "abstract",
                    "Abstract",
                    CalloutTone::Hint,
                    CalloutIcon::Extra(LucideIcon::MessageSquareWarning),
                ),
                (
                    "summary",
                    "Summary",
                    CalloutTone::Hint,
                    CalloutIcon::Extra(LucideIcon::MessageSquareWarning),
                ),
                (
                    "warning",
                    "Warning",
                    CalloutTone::Warning,
                    CalloutIcon::Builtin(IconName::TriangleAlert),
                ),
                (
                    "caution",
                    "Caution",
                    CalloutTone::Error,
                    CalloutIcon::Extra(LucideIcon::Ban),
                ),
                (
                    "danger",
                    "Danger",
                    CalloutTone::Error,
                    CalloutIcon::Extra(LucideIcon::Ban),
                ),
                (
                    "error",
                    "Error",
                    CalloutTone::Error,
                    CalloutIcon::Extra(LucideIcon::Ban),
                ),
                (
                    "bug",
                    "Bug",
                    CalloutTone::Error,
                    CalloutIcon::Extra(LucideIcon::Ban),
                ),
            ];
            let mut ext = MarkdownExtensions::default().parser_revision(1);
            for (name, title, tone, icon) in callouts {
                ext = ext.block_surface(name, move |_, cx| {
                    callout_surface(title, tone, icon.clone(), cx)
                });
            }
            ext
        })
        .clone()
}

/// Parsed static Shields.io badge (`img.shields.io/badge/...` or `img.shields.io/static/v1?...`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ShieldsBadge {
    pub(crate) label: Option<String>,
    pub(crate) message: String,
    pub(crate) color: Hsla,
    pub(crate) label_color: Option<Hsla>,
}

fn parse_shields_color(raw: &str) -> Option<Hsla> {
    let clean = raw.trim().trim_start_matches('#').to_ascii_lowercase();
    let hex_value: u32 = match clean.as_str() {
        "brightgreen" | "success" => 0x44cc11,
        "green" => 0x97ca00,
        "yellowgreen" => 0xa4a61d,
        "yellow" => 0xdfb317,
        "orange" | "important" => 0xfe7d37,
        "red" | "critical" => 0xe05d44,
        "blue" | "informational" => 0x007ec6,
        "lightgrey" | "lightgray" | "inactive" => 0x9f9f9f,
        "grey" | "gray" => 0x555555,
        "blueviolet" => 0x8a2be2,
        "ff69b4" | "pink" => 0xff69b4,
        _ if clean.len() == 6 => u32::from_str_radix(&clean, 16).ok()?,
        _ if clean.len() == 3 => {
            let bytes = clean.as_bytes();
            let r = u32::from_str_radix(&clean[0..1], 16).ok()?;
            let g = u32::from_str_radix(&clean[1..2], 16).ok()?;
            let b = u32::from_str_radix(&clean[2..3], 16).ok()?;
            let _ = bytes;
            ((r * 17) << 16) | ((g * 17) << 8) | (b * 17)
        }
        _ => return None,
    };
    Some(rgb(hex_value).into())
}

fn decode_shields_segment(raw: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(raw).decode_utf8_lossy();
    let chars: Vec<char> = decoded.chars().collect();
    let mut out = String::with_capacity(decoded.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '-' && chars.get(i + 1) == Some(&'-') {
            out.push('-');
            i += 2;
        } else if chars[i] == '_' && chars.get(i + 1) == Some(&'_') {
            out.push('_');
            i += 2;
        } else if chars[i] == '_' {
            out.push(' ');
            i += 1;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn split_shields_path_parts(spec: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = spec.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '-' {
            if chars.get(i + 1) == Some(&'-') {
                current.push('-');
                current.push('-');
                i += 2;
                continue;
            }
            parts.push(std::mem::take(&mut current));
            i += 1;
            continue;
        }
        current.push(chars[i]);
        i += 1;
    }
    parts.push(current);
    parts
        .into_iter()
        .map(|part| decode_shields_segment(&part))
        .collect()
}

pub(crate) fn parse_shields_badge(raw_url: &str) -> Option<ShieldsBadge> {
    let parsed = url::Url::parse(raw_url).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("img.shields.io") {
        return None;
    }
    let path = parsed.path();
    let mut query_label = None;
    let mut query_message = None;
    let mut query_color = None;
    let mut query_label_color = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "label" => query_label = Some(v.into_owned()),
            "message" => query_message = Some(v.into_owned()),
            "color" => query_color = parse_shields_color(&v),
            "labelColor" => query_label_color = parse_shields_color(&v),
            _ => {}
        }
    }

    if path == "/static/v1" {
        let message = query_message?;
        let color = query_color.unwrap_or_else(|| rgb(0x007ec6).into());
        return Some(ShieldsBadge {
            label: query_label.filter(|l| !l.is_empty()),
            message,
            color,
            label_color: query_label_color,
        });
    }

    let spec = path.strip_prefix("/badge/")?;
    let spec = spec.strip_suffix(".svg").unwrap_or(spec);
    let parts = split_shields_path_parts(spec);
    let (mut label, message, mut color) = match parts.as_slice() {
        [label, message, color] => (
            (!label.is_empty()).then(|| label.clone()),
            message.clone(),
            parse_shields_color(color).unwrap_or_else(|| rgb(0x007ec6).into()),
        ),
        [message, color] => (
            None,
            message.clone(),
            parse_shields_color(color).unwrap_or_else(|| rgb(0x007ec6).into()),
        ),
        _ => return None,
    };
    if let Some(override_label) = query_label {
        label = (!override_label.is_empty()).then_some(override_label);
    }
    if let Some(override_color) = query_color {
        color = override_color;
    }
    Some(ShieldsBadge {
        label,
        message,
        color,
        label_color: query_label_color,
    })
}

fn badge_contrast_text(bg: Hsla) -> Hsla {
    let rgba = bg.to_rgb();
    let luminance = 0.2126 * rgba.r + 0.7152 * rgba.g + 0.0722 * rgba.b;
    if luminance > 0.55 {
        rgb(0x1c1c1e).into()
    } else {
        rgb(0xffffff).into()
    }
}

pub(crate) type BadgeClickHandler =
    Box<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static>;

pub(crate) fn render_shields_badge(
    id: SharedString,
    alt: &str,
    badge: &ShieldsBadge,
    on_click: Option<BadgeClickHandler>,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let accessible = if alt.trim().is_empty() {
        match &badge.label {
            Some(label) => format!("{label}: {}", badge.message),
            None => badge.message.clone(),
        }
    } else {
        alt.to_string()
    };
    let label_bg = badge.label_color.unwrap_or_else(|| {
        if palette.is_dark {
            palette.elevated
        } else {
            rgb(0x555555).into()
        }
    });
    let label_fg = badge_contrast_text(label_bg);
    let msg_fg = badge_contrast_text(badge.color);

    h_flex()
        .id(id)
        .test_support()
        .aria_label(accessible)
        .h(px(20.0))
        .items_stretch()
        .rounded(px(4.0))
        .overflow_hidden()
        .border_1()
        .border_color(palette.tint(palette.border, 0.7))
        .text_size(px(11.0))
        .line_height(px(12.0))
        .font_medium()
        .when_some(on_click, |el, handler| {
            el.cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .on_click(move |ev, window, cx| handler(ev, window, cx))
        })
        .when_some(badge.label.as_ref(), |el, label| {
            el.child(
                h_flex()
                    .px_2()
                    .items_center()
                    .bg(label_bg)
                    .text_color(label_fg)
                    .child(label.clone()),
            )
        })
        .child(
            h_flex()
                .px_2()
                .items_center()
                .bg(badge.color)
                .text_color(msg_fg)
                .child(badge.message.clone()),
        )
        .into_any_element()
}

fn render_markdown_text_chunk(
    seg_id: SharedString,
    chunk: &SharedString,
    md: &MarkdownContext<'_>,
    md_style: BaseTextViewStyle,
    cx: &mut App,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let wm = md.workspace_model.clone();
    let tv = if let Some(cache) = &md.text_views {
        let state = cache.borrow_mut().get_or_create(seg_id, chunk, cx);
        BaseTextView::new(&state)
    } else {
        BaseTextView::markdown(seg_id, chunk.clone())
    }
    .style(md_style)
    .selectable(true)
    .on_link_click(move |url: &SharedString, _, window, cx| {
        wm.update(cx, |m, cx| m.open_external_link(url.as_ref(), window, cx));
    });

    div()
        .w_full()
        .min_w_0()
        .text_sm()
        .line_height(px(21.0))
        .text_color(fg)
        .child(tv)
        .into_any_element()
}

pub(crate) fn render_markdown_image(
    base_id: &ElementId,
    seg_idx: usize,
    alt: &str,
    url: &str,
    md: &MarkdownImageContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let radius = cx.theme().radius;
    let alt = alt.to_string();
    let url = url.to_string();
    let loadable = md.project_id.is_some() && is_github_image_url(&url);
    let fetch_url = resolve_signed_url(&url, md.signed_images).to_string();
    let cache_entry = if loadable {
        GithubImageCache::try_entity(cx).and_then(|cache| cache.read(cx).get(&url).cloned())
    } else {
        None
    };

    if loadable
        && cache_entry.is_none()
        && let Some(pid) = md.project_id
    {
        request_cached_image(pid, url.clone(), fetch_url.clone(), cx);
    }

    match cache_entry {
        Some(ImageEntry::Loaded {
            image,
            natural_size,
            ..
        }) => {
            let img_for_click = Arc::clone(&image);
            let alt_for_click = alt;
            let url_for_click = url;
            let wm_for_click = md.workspace_model.clone();
            let img_id = SharedString::from(format!("{base_id}-img-{seg_idx}"));
            let image_element_id = format!("{img_id}-content");
            let (button_max_w, image_content) = if let Some((nat_w, nat_h)) = natural_size
                && nat_w > 0
                && nat_h > 0
            {
                let max_h_px = 16.25 * 16.0;
                let aspect = nat_w as f32 / nat_h as f32;
                let scale = (max_h_px / nat_h as f32).min(1.0);
                let target_w = (nat_w as f32 * scale).max(48.0);
                let el = div()
                    .w_full()
                    .max_h(rems(16.25))
                    .aspect_ratio(aspect)
                    .child(
                        img(ImageSource::Image(image))
                            .id(image_element_id)
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .into_any_element();
                (Some(px(target_w)), el)
            } else {
                let el = img(ImageSource::Image(image))
                    .id(image_element_id)
                    .w_full()
                    .max_h(rems(16.25))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element();
                (None, el)
            };
            let button = Button::new(img_id)
                .ghost()
                .accessibility_label(if alt_for_click.trim().is_empty() {
                    "View image full size".to_string()
                } else {
                    format!("View {} full size", alt_for_click)
                })
                .tooltip("View full size")
                .p_0()
                .h_auto()
                .relative()
                .w_full()
                .when_some(button_max_w, |btn, max_w| btn.max_w(max_w))
                .rounded(radius)
                .border_1()
                .border_color(palette.border)
                .bg(palette.background)
                .overflow_hidden()
                .on_click(move |_, window, cx| {
                    if let Some(workspace_model) = &wm_for_click {
                        open_image_lightbox(
                            Arc::clone(&img_for_click),
                            natural_size,
                            alt_for_click.clone(),
                            url_for_click.clone(),
                            workspace_model.clone(),
                            window,
                            cx,
                        );
                    } else {
                        open_local_image_lightbox(
                            Arc::clone(&img_for_click),
                            natural_size,
                            alt_for_click.clone(),
                            url_for_click.clone(),
                            window,
                            cx,
                        );
                    }
                })
                .child(image_content)
                .child(
                    div()
                        .absolute()
                        .right_2()
                        .bottom_2()
                        .px_1()
                        .py_0p5()
                        .rounded(radius)
                        .bg(palette.tint(palette.background, 0.82))
                        .border_1()
                        .border_color(palette.border)
                        .child(
                            Icon::new(LucideIcon::Maximize2)
                                .xsmall()
                                .text_color(palette.text_muted),
                        ),
                );
            h_flex()
                .w_full()
                .min_w_0()
                .items_start()
                .child(button)
                .into_any_element()
        }
        None if loadable => render_image_loading_placeholder(&alt, radius, cx),
        Some(ImageEntry::Loading) => render_image_loading_placeholder(&alt, radius, cx),
        _ => {
            let on_open_external_link = Rc::clone(&md.on_open_external_link);
            let open_url = url.clone();
            let retry_url = url;
            let retry_fetch = fetch_url;
            let pid_opt = md.project_id;
            h_flex()
                .id(SharedString::from(format!(
                    "{base_id}-img-fallback-{seg_idx}"
                )))
                .test_support()
                .aria_label(format!("Remote image: {alt}"))
                .flex_wrap()
                .gap_1p5()
                .items_center()
                .px_2()
                .py_0p5()
                .rounded(radius)
                .border_1()
                .border_color(palette.border)
                .bg(palette.surface)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(if alt.is_empty() {
                            "Image".to_string()
                        } else {
                            alt
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("{base_id}-img-open-{seg_idx}")))
                        .ghost()
                        .xsmall()
                        .icon(IconName::ExternalLink)
                        .label("Open image")
                        .on_click(move |_, window, cx| {
                            on_open_external_link(open_url.clone(), window, cx);
                        }),
                )
                .when(loadable && pid_opt.is_some(), |row| {
                    let pid = pid_opt.unwrap_or_default();
                    row.child(
                        Button::new(SharedString::from(format!("{base_id}-img-retry-{seg_idx}")))
                            .ghost()
                            .xsmall()
                            .label("Retry")
                            .on_click(move |_, _, cx| {
                                retry_cached_image(pid, retry_url.clone(), retry_fetch.clone(), cx);
                            }),
                    )
                })
                .into_any_element()
        }
    }
}

/// Renders a single virtualized [`MarkdownBlock`] (one top-level prose block or embedded image).
pub fn render_markdown_block(
    id: impl Into<ElementId>,
    block: &MarkdownBlock,
    md: &MarkdownContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let base_id: ElementId = id.into();
    match block {
        MarkdownBlock::Text { markdown, .. } => {
            let seg_id = SharedString::from(format!("{base_id}-txt"));
            render_markdown_text_chunk(
                seg_id,
                markdown,
                md,
                github_markdown_text_view_style(cx),
                cx,
            )
        }
        MarkdownBlock::Image { alt, url } => {
            render_markdown_image(&base_id, 0, alt, url, &MarkdownImageContext::github(md), cx)
        }
    }
}

/// Renders GitHub-flavored Markdown with clickable links, `@mentions`, and clickable GitHub images
/// that open in a large Lightbox dialog.
pub fn render_markdown(
    id: impl Into<ElementId>,
    body: &str,
    md: &MarkdownContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return div()
            .text_xs()
            .italic()
            .text_color(cx.theme().muted_foreground)
            .child("No description provided.")
            .into_any_element();
    }

    let base_id: ElementId = id.into();
    let segments = cached_markdown_segments(trimmed);
    if segments.is_empty() {
        return div()
            .text_xs()
            .italic()
            .text_color(cx.theme().muted_foreground)
            .child("No description provided.")
            .into_any_element();
    }

    let md_style = github_markdown_text_view_style(cx);
    let mut children: Vec<AnyElement> = Vec::with_capacity(segments.len());
    for (seg_idx, segment) in segments.iter().enumerate() {
        match segment {
            MarkdownSegment::Text(chunk) => {
                let seg_id = SharedString::from(format!("{base_id}-txt-{seg_idx}"));
                children.push(render_markdown_text_chunk(
                    seg_id,
                    chunk,
                    md,
                    md_style.clone(),
                    cx,
                ));
            }
            MarkdownSegment::Image { alt, url } => {
                children.push(render_markdown_image(
                    &base_id,
                    seg_idx,
                    alt,
                    url,
                    &MarkdownImageContext::github(md),
                    cx,
                ));
            }
            MarkdownSegment::Mermaid { source } => {
                let seg_id = SharedString::from(format!("{base_id}-mermaid-{seg_idx}"));
                let markdown = SharedString::from(format!("```mermaid\n{source}\n```"));
                children.push(render_markdown_text_chunk(
                    seg_id,
                    &markdown,
                    md,
                    md_style.clone(),
                    cx,
                ));
            }
        }
    }

    v_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .children(children)
        .into_any_element()
}

/// Parses a 6-digit GitHub label hex color (without `#`) into an [`Hsla`] tint.
pub fn parse_hex_label_color(hex: &str) -> Option<Hsla> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(clean, 16).ok()?;
    Some(rgb(value).into())
}

/// Renders a GitHub label pill matching upstream `.pr-label` (`20px` height, rounded pill, tinted
/// background and border, and readable foreground).
pub fn render_label_badge(label: &PullRequestLabel, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let tint = parse_hex_label_color(&label.color).unwrap_or(palette.text_disabled);
    let bg = palette.tint(tint, 0.20);
    let border = palette.tint(tint, 0.50);
    let text_color = if palette.is_dark {
        mix_hsla(tint, palette.text_bright, 0.55)
    } else {
        mix_hsla(tint, palette.text_bright, 0.35)
    };

    div()
        .h(px(20.0))
        .px(px(7.0))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .flex()
        .items_center()
        .text_size(px(11.5))
        .font_medium()
        .line_height(px(12.0))
        .text_color(text_color)
        .child(label.name.clone())
        .into_any_element()
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_iso_utc_secs(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = iso.get(0..4)?.parse().ok()?;
    let month: i64 = iso.get(5..7)?.parse().ok()?;
    let day: i64 = iso.get(8..10)?.parse().ok()?;
    let hour: i64 = iso.get(11..13)?.parse().ok()?;
    let min: i64 = iso.get(14..16)?.parse().ok()?;
    let sec: i64 = iso.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

/// Formats an ISO-8601 timestamp relative to `now_secs` (`"just now"`, `"5m"`, `"2h"`, `"3d"`, `"1w"`, `"2mo"`, `"1y"`).
pub fn format_relative_at(iso: &str, now_secs: i64) -> String {
    let trimmed = iso.trim();
    if let Some(ts) = parse_iso_utc_secs(trimmed) {
        let diff = now_secs - ts;
        if diff >= 0 {
            return if diff < 60 {
                "just now".to_string()
            } else if diff < 3600 {
                format!("{}m", diff / 60)
            } else if diff < 86_400 {
                format!("{}h", diff / 3600)
            } else if diff < 7 * 86_400 {
                format!("{}d", diff / 86_400)
            } else if diff < 30 * 86_400 {
                format!("{}w", diff / (7 * 86_400))
            } else if diff < 365 * 86_400 {
                format!("{}mo", diff / (30 * 86_400))
            } else {
                format!("{}y", diff / (365 * 86_400))
            };
        }
    }
    if trimmed.len() >= 10 && trimmed.as_bytes()[4] == b'-' && trimmed.as_bytes()[7] == b'-' {
        trimmed[..10].to_string()
    } else {
        trimmed.to_string()
    }
}

/// Formats an ISO-8601 timestamp (`2026-05-01T12:34:56Z`) relative to the current wall clock.
pub fn format_relative_iso(iso: &str) -> String {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_relative_at(iso, now_secs)
}

/// Formats `"opened 1w ago"` or `"opened just now"`.
pub fn format_opened_ago(iso: &str) -> String {
    let rel = format_relative_iso(iso);
    if rel == "just now" {
        "opened just now".to_string()
    } else if rel.is_empty() {
        String::new()
    } else {
        format!("opened {rel} ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_segment_identity_survives_unrelated_insertions() {
        let before = split_local_markdown_segments(
            "# Guide\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n![Diagram](./diagram.png)\n",
        );
        let before_ids = markdown_segment_ids(&before);
        let after = split_local_markdown_segments(
            "![New](./new.png)\n\n# Guide\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n![Diagram](./diagram.png)\n",
        );
        let after_ids = markdown_segment_ids(&after);

        for segment_ix in 0..before.len() {
            let after_ix = after
                .iter()
                .position(|segment| segment == &before[segment_ix])
                .expect("the original segment remains after the insertion");
            assert_eq!(before_ids[segment_ix], after_ids[after_ix]);
        }

        let duplicates = split_local_markdown_segments(
            "```mermaid\nflowchart LR\nA --> B\n```\n\n```mermaid\nflowchart LR\nA --> B\n```\n",
        );
        let duplicate_ids = markdown_segment_ids(&duplicates);
        assert_ne!(duplicate_ids[0], duplicate_ids[1]);
    }

    #[test]
    fn parses_valid_and_invalid_label_hex_colors() {
        assert!(parse_hex_label_color("d73a4a").is_some());
        assert!(parse_hex_label_color("#0e8a16").is_some());
        assert!(parse_hex_label_color("xyz").is_none());
        assert!(parse_hex_label_color("").is_none());
    }

    #[test]
    fn splits_markdown_images_and_cleans_noise() {
        let src = "\
<!-- hidden comment -->
Hello @alice, check this:
<img src=\"https://github.com/user-attachments/assets/84ccda0a-5c4a-4fe4-b897-ed3f90e852b2\" alt=\"Screenshot\">
And ![diagram](https://raw.githubusercontent.com/org/repo/main/a.png)
`code @bob` should not linkify.
---
updated-dependencies:
- dependency-name: foo
...
";
        let segs = split_markdown_segments(src);
        assert!(segs.iter().any(|s| matches!(
            s,
            MarkdownSegment::Image { alt, url }
            if alt == "Screenshot" && url.contains("user-attachments/assets")
        )));
        assert!(segs.iter().any(|s| matches!(
            s,
            MarkdownSegment::Image { alt, url }
            if alt == "diagram" && url.contains("raw.githubusercontent.com")
        )));
        let joined_text: String = segs
            .iter()
            .filter_map(|s| match s {
                MarkdownSegment::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!joined_text.contains("hidden comment"));
        assert!(!joined_text.contains("updated-dependencies"));
        assert!(joined_text.contains("[@alice](https://github.com/alice)"));
        assert!(joined_text.contains("`code @bob`"));
    }

    #[test]
    fn local_markdown_splits_relative_images_without_changing_github_parsing() {
        let source = "Before\n\n![Diagram](./docs/My%20Diagram.png?raw=1#preview)\n\n<img src=\"../assets/logo.svg\" alt=\"Logo\">\n";
        let local = split_local_markdown_segments(source);
        assert!(local.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Image { alt, url }
                if alt == "Diagram" && url == "./docs/My%20Diagram.png?raw=1#preview"
        )));
        assert!(local.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Image { alt, url }
                if alt == "Logo" && url == "../assets/logo.svg"
        )));

        let github = split_markdown_segments(source);
        assert!(!github.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Image { url, .. } if !is_https_url(url)
        )));
    }

    #[test]
    fn local_markdown_extracts_mermaid_fences_without_changing_github_markdown() {
        let source = "Before\n\n```mermaid\nflowchart LR\n  A[\"one<br/>two\"] -.-> B[(Store)]\n```\n\nAfter\n\n```rust\nlet br = \"<br/>\";\n```\n";
        let local = split_local_markdown_segments(source);
        assert!(local.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Mermaid { source }
                if source == "flowchart LR\n  A[\"one<br/>two\"] -.-> B[(Store)]"
        )));
        assert!(local.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Text(text) if text.contains("let br = \"<br/>\";")
        )));

        let github = split_markdown_segments(source);
        assert!(
            !github
                .iter()
                .any(|segment| matches!(segment, MarkdownSegment::Mermaid { .. }))
        );
    }

    #[test]
    fn formats_iso_timestamps_relatively() {
        let base = parse_iso_utc_secs("2026-05-01T12:00:00Z").unwrap_or(0);
        assert_eq!(format_relative_at("2026-05-01T11:59:30Z", base), "just now");
        assert_eq!(format_relative_at("2026-05-01T11:55:00Z", base), "5m");
        assert_eq!(format_relative_at("2026-05-01T10:00:00Z", base), "2h");
        assert_eq!(format_relative_at("2026-04-28T12:00:00Z", base), "3d");
        assert_eq!(format_relative_at("2026-04-20T12:00:00Z", base), "1w");
        assert_eq!(format_relative_at("2026-02-20T12:00:00Z", base), "2mo");
        assert_eq!(format_relative_at("2024-05-01T12:00:00Z", base), "2y");
        assert_eq!(
            format_relative_at("2026-05-02T12:00:00Z", base),
            "2026-05-02"
        );
        assert_eq!(format_relative_at("yesterday", base), "yesterday");
    }

    #[test]
    fn contains_ascii_ignore_case_matches_without_alloc() {
        assert!(contains_ascii_ignore_case(
            "Updated <RELATIVE-TIME datetime=\"2026-01-01\">",
            "<relative-time"
        ));
        assert!(!contains_ascii_ignore_case("hello world", "<relative-time"));
        assert!(contains_ascii_ignore_case("abc", ""));
        assert!(!contains_ascii_ignore_case("ab", "abc"));
    }

    #[test]
    fn splits_markdown_into_virtualizable_blocks() {
        let src = "\
## Summary

First paragraph with [ref][r1].

- **Item 1** with `code`
  - nested child
- [x] Task 2
  ```rust
  let x = 1;
  ```

1. Step one
1. Step two

> Quoted line

| A | B |
| --- | --- |
| 1 | 2 |

![img](https://raw.githubusercontent.com/org/repo/main/a.png)

[r1]: https://example.com
";
        let blocks = split_markdown_blocks(src);
        assert!(matches!(
            &blocks[0],
            MarkdownBlock::Text { markdown, compact_gap: false } if markdown.as_ref() == "## Summary"
        ));
        assert!(matches!(
            &blocks[1],
            MarkdownBlock::Text { markdown, compact_gap: false }
            if markdown.contains("First paragraph")
        ));
        assert!(matches!(
            &blocks[2],
            MarkdownBlock::Text { markdown, compact_gap: true }
            if markdown.contains("- **Item 1**") && markdown.contains("  - nested child")
        ));
        assert!(matches!(
            &blocks[3],
            MarkdownBlock::Text { markdown, compact_gap: true }
            if markdown.contains("- [x] Task 2") && markdown.contains("let x = 1;")
        ));
        assert!(matches!(
            &blocks[4],
            MarkdownBlock::Text { markdown, compact_gap: true } if markdown.as_ref() == "1. Step one"
        ));
        assert!(matches!(
            &blocks[5],
            MarkdownBlock::Text { markdown, compact_gap: true } if markdown.as_ref() == "2. Step two"
        ));
        assert!(matches!(
            &blocks[6],
            MarkdownBlock::Text { markdown, compact_gap: false } if markdown.as_ref() == "> Quoted line"
        ));
        assert!(matches!(
            &blocks[7],
            MarkdownBlock::Text { markdown, compact_gap: false } if markdown.contains("| A | B |")
        ));
        assert!(matches!(
            &blocks[8],
            MarkdownBlock::Image { alt, url }
            if alt == "img" && url == "https://raw.githubusercontent.com/org/repo/main/a.png"
        ));
    }

    #[test]
    fn preserves_markdown_footnotes_while_stripping_link_ref_definitions() {
        let src = "Body with footnote[^1].\n\n[^1]: Footnote text\n\n[vc]: https://example.com\n";
        let segments = split_markdown_segments(src);
        assert_eq!(segments.len(), 1);
        let MarkdownSegment::Text(text) = &segments[0] else {
            panic!("expected text segment");
        };
        assert!(text.contains("[^1]: Footnote text"));
        assert!(!text.contains("[vc]: https://example.com"));

        let blocks = split_markdown_blocks(src);
        assert!(
            blocks.iter().any(
                |b| matches!(b, MarkdownBlock::Text { markdown, .. } if markdown.contains("[^1]: Footnote text"))
            )
        );
    }

    #[test]
    fn local_markdown_items_preserve_html_image_hints_and_drop_empty_wrappers() {
        let src = r#"
<p align="center">
  <img width="128" height="128" alt="Oxide logo" src="assets/icons/oxide-app-icon.svg" />
</p>

<h1 align="center">Oxide</h1>

<p align="center">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg" /></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platform-macOS-lightgrey.svg" />
</p>
"#;
        let items = split_local_markdown_items(src);
        assert_eq!(items.len(), 4);
        assert!(matches!(
            &items[0].segment,
            MarkdownSegment::Image { alt, url }
            if alt == "Oxide logo" && url == "assets/icons/oxide-app-icon.svg"
        ));
        assert_eq!(
            items[0].image_hints,
            MarkdownImageHints {
                width: Some(128),
                height: Some(128),
                centered: true,
                ..Default::default()
            }
        );
        assert!(matches!(
            &items[1].segment,
            MarkdownSegment::Text(text) if text.as_ref() == "<h1 align=\"center\">Oxide</h1>"
        ));
        assert!(matches!(
            &items[2].segment,
            MarkdownSegment::Image { alt, .. } if alt == "License: MIT"
        ));
        assert!(items[2].image_hints.centered);
        assert_eq!(items[2].image_hints.link_href.as_deref(), Some("LICENSE"));
        assert!(matches!(
            &items[3].segment,
            MarkdownSegment::Image { alt, .. } if alt == "Platforms"
        ));
        assert!(items[3].image_hints.centered);
        assert_eq!(items[3].image_hints.link_href, None);
    }

    #[test]
    fn parses_shields_io_badges_including_real_readme_badges() {
        let license = parse_shields_badge("https://img.shields.io/badge/license-MIT-blue.svg")
            .expect("license badge");
        assert_eq!(license.label.as_deref(), Some("license"));
        assert_eq!(license.message, "MIT");

        let platforms = parse_shields_badge(
            "https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey.svg",
        )
        .expect("platforms badge");
        assert_eq!(platforms.label.as_deref(), Some("platform"));
        assert_eq!(platforms.message, "macOS | Windows | Linux");

        let built = parse_shields_badge(
            "https://img.shields.io/badge/built%20with-Rust%20%2B%20GPUI-orange.svg",
        )
        .expect("built with badge");
        assert_eq!(built.label.as_deref(), Some("built with"));
        assert_eq!(built.message, "Rust + GPUI");

        let escaped = parse_shields_badge("https://img.shields.io/badge/pre--release-v1__0-ff69b4")
            .expect("escaped badge");
        assert_eq!(escaped.label.as_deref(), Some("pre-release"));
        assert_eq!(escaped.message, "v1_0");

        let static_v1 = parse_shields_badge(
            "https://img.shields.io/static/v1?label=build&message=passing&color=brightgreen",
        )
        .expect("static v1 badge");
        assert_eq!(static_v1.label.as_deref(), Some("build"));
        assert_eq!(static_v1.message, "passing");

        assert!(parse_shields_badge("https://example.com/badge.png").is_none());
    }

    #[test]
    fn real_readme_header_extracts_centered_logo_and_consecutive_badges() {
        let readme = include_str!("../../../../README.md");
        let items = split_local_markdown_items(readme);
        assert!(matches!(
            &items[0].segment,
            MarkdownSegment::Image { url, .. } if url == "assets/icons/oxide-app-icon.svg"
        ));
        assert_eq!(
            items[0].image_hints,
            MarkdownImageHints {
                width: Some(112),
                height: Some(112),
                centered: true,
                ..Default::default()
            }
        );
        let badge_start = items
            .iter()
            .position(|item| {
                matches!(
                    &item.segment,
                    MarkdownSegment::Image { url, .. } if url.contains("img.shields.io")
                )
            })
            .expect("shields.io badge");
        assert_eq!(
            items[badge_start].image_hints.link_href.as_deref(),
            Some("https://github.com/getoxide/oxide/releases/latest")
        );
        assert_eq!(
            items[badge_start + 1].image_hints.link_href.as_deref(),
            Some("LICENSE")
        );
        for offset in 0..3 {
            assert!(
                matches!(
                    &items[badge_start + offset].segment,
                    MarkdownSegment::Image { url, .. } if url.contains("img.shields.io")
                ),
                "badge {offset} must be consecutive"
            );
            assert!(items[badge_start + offset].image_hints.centered);
        }

        let nav_bar = items
            .iter()
            .find_map(|item| item.centered_links.as_ref())
            .expect("centered nav link bar");
        let hrefs: Vec<&str> = nav_bar.0.iter().map(|link| link.href.as_str()).collect();
        assert_eq!(
            hrefs,
            vec![
                "#install",
                "#features",
                "#quick-start",
                "#faq",
                "https://getoxide.dev",
            ]
        );
    }

    struct StyledMarkdown(fn(&App) -> BaseTextViewStyle);

    impl gpui_kit::Render for StyledMarkdown {
        fn render(
            &mut self,
            _: &mut Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            div().size_full().child(
                BaseTextView::markdown("headings", "# One\n\n## Two\n\n### Three\n\n#### Four")
                    .style((self.0)(cx)),
            )
        }
    }

    #[gpui_kit::test]
    fn level_one_and_two_headings_have_a_rule_in_both_themes(cx: &mut gpui_kit::TestAppContext) {
        use crate::theme::{Appearance, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT};

        cx.update(gpui_kit::init);
        let styles: [fn(&App) -> BaseTextViewStyle; 2] = [
            github_markdown_text_view_style,
            obsidian_markdown_text_view_style,
        ];
        for theme_name in [THEME_OXIDE_DARK, THEME_OXIDE_LIGHT] {
            cx.update(|cx| {
                crate::theme::apply_theme(
                    Appearance {
                        theme_name: theme_name.to_string(),
                        ..Appearance::default()
                    },
                    cx,
                );
            });
            for style in styles {
                let (_, window) = cx.add_window_view(move |_, _| StyledMarkdown(style));
                window.run_until_parked();
                window.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    // A one-sided border paints as a 1px strip filled with its color.
                    let rule: gpui_kit::Background = cx.theme().border.into();
                    let strip = 1.0 * window.scale_factor();
                    let rules = window
                        .painted_quads()
                        .into_iter()
                        .filter(|q| {
                            q.background == rule && q.content_mask.bounds.size.height.0 == strip
                        })
                        .count();
                    assert_eq!(rules, 2, "{theme_name}");
                });
            }
        }
    }

    #[test]
    fn normalizes_line_endings_and_strips_stray_control_chars() {
        let raw = "Line 1\r\nLine 2\rLine 3\n\tindented\x07bell\x08bs\x0bvt\x0cff\x1besc\x7fdel";
        let blocks = split_markdown_blocks(raw);
        assert_eq!(blocks.len(), 1);
        let MarkdownBlock::Text { markdown, .. } = &blocks[0] else {
            panic!("expected text block");
        };
        assert_eq!(
            markdown.as_ref(),
            "Line 1\nLine 2\nLine 3\n\tindentedbellbsvtffescdel"
        );
    }
}
