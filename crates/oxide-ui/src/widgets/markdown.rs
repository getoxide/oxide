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
    TestSupportExt as _, Window, div, img, linear_color_stop, linear_gradient, px, rems, rgb,
};
use oxide_core::{GithubTarget, LockExt as _, PullRequestLabel, SignedImage};

use super::image_lightbox::{ImageLightbox, ImageOrigin};
use super::images::{
    GithubImageCache, ImageEntry, is_github_image_url, request_cached_image_for_target,
    resolve_signed_url, retry_cached_image_for_target, viewer_button,
};
use super::loading::render_image_loading_placeholder;
use super::release_tags::ReleaseTag;
use crate::assets::LucideIcon;
use crate::links::open_external_link;
use crate::preferences::MarkdownTablesOption;
use crate::theme::{OxideTheme, mix_hsla};

/// Context needed to render GitHub Markdown with authenticated private images and external links.
#[derive(Clone)]
pub struct MarkdownContext<'a> {
    pub project_id: Option<u32>,
    pub repo_slug: Option<&'a str>,
    pub signed_images: &'a [SignedImage],
    pub text_views: Option<Rc<RefCell<MarkdownViewCache>>>,
    pub on_link_click: Option<MarkdownLinkHandler>,
}

pub type ExternalLinkHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type MarkdownLinkHandler = Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>;

/// Image-loading and opening policy shared by GitHub Surfaces and local Code workspace previews.
pub struct MarkdownImageContext<'a> {
    project_id: Option<u32>,
    signed_images: &'a [SignedImage],
    /// GitHub images can also be opened in the browser from the lightbox; local ones cannot.
    on_github: bool,
    on_open_external_link: ExternalLinkHandler,
}

impl<'a> MarkdownImageContext<'a> {
    fn github(context: &MarkdownContext<'a>) -> Self {
        Self {
            project_id: context.project_id,
            signed_images: context.signed_images,
            on_github: true,
            on_open_external_link: Rc::new(|url: String, window: &mut Window, cx: &mut App| {
                open_external_link(&url, window, cx);
            }),
        }
    }

    pub fn local(project_id: Option<u32>, on_open_external_link: ExternalLinkHandler) -> Self {
        Self {
            project_id,
            signed_images: &[],
            on_github: false,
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
pub struct MarkdownImageHints {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub centered: bool,
    pub link_href: Option<String>,
    pub theme_sources: ImageThemeSources,
}

/// The `<picture>` sources that replace an image's own URL under a dark or a light theme.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageThemeSources {
    pub dark: Option<String>,
    pub light: Option<String>,
}

/// A link extracted from a centered HTML navigation bar (`<p align="center"><a href="...">...</a></p>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CenteredNavLink {
    pub label: String,
    pub href: String,
}

/// A local Markdown segment paired with optional HTML layout hints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMarkdownItem {
    /// What the item shows when no theme source applies; draw [`Self::segment_for_theme`] instead.
    pub segment: MarkdownSegment,
    pub image_hints: MarkdownImageHints,
    pub centered_links: Option<(Vec<CenteredNavLink>, String)>,
}

impl LocalMarkdownItem {
    /// The segment to show under a dark or a light theme: a `<picture>` image takes the URL of its
    /// source for that theme, everything else is the same in both.
    pub fn segment_for_theme(&self, is_dark: bool) -> MarkdownSegment {
        let sources = &self.image_hints.theme_sources;
        let source = if is_dark {
            &sources.dark
        } else {
            &sources.light
        };
        match (&self.segment, source) {
            (MarkdownSegment::Image { alt, .. }, Some(url)) => MarkdownSegment::Image {
                alt: alt.clone(),
                url: url.clone(),
            },
            (segment, _) => segment.clone(),
        }
    }
}

/// Content-derived identity for a retained Markdown segment.
///
/// The occurrence distinguishes repeated identical segments without coupling unrelated segments
/// to their mutable positions in the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MarkdownSegmentId {
    kind: &'static str,
    content_hash: u64,
    occurrence: usize,
}

impl MarkdownSegmentId {
    pub fn key(self) -> String {
        format!(
            "{}:{:016x}:{}",
            self.kind, self.content_hash, self.occurrence
        )
    }

    pub fn occurrence(self) -> usize {
        self.occurrence
    }
}

pub fn markdown_segment_ids(segments: &[MarkdownSegment]) -> Vec<MarkdownSegmentId> {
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

    /// Drops cached entries whose key starts with `prefix`.
    pub fn remove_prefix(&mut self, prefix: &str) {
        self.entries.retain(|key, _| !key.starts_with(prefix));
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

fn replace_img_tags_with_markdown(src: &str) -> String {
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
        if is_https_url(&url) {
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

fn clean_markdown_source(src: &str) -> String {
    let normalized = normalize_markdown_source(src);
    let no_comments = strip_html_comments(&normalized);
    let no_dependabot = strip_dependabot_trailer(&no_comments);
    let with_times = replace_relative_times(&no_dependabot);
    let with_imgs = replace_img_tags_with_markdown(&with_times);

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
            split_marks_around_inline_code(line)
                .replace("<br>", "\n")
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

/// Extracts `owner/repo` from a GitHub URL such as `https://github.com/owner/repo/pull/12`.
pub fn github_repo_slug_from_url(url: &str) -> Option<&str> {
    let rest = url
        .trim()
        .strip_prefix("https://github.com/")
        .or_else(|| url.trim().strip_prefix("http://github.com/"))?;
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    let slug_len = owner.len() + 1 + repo.len();
    Some(&rest[..slug_len])
}

/// Parses `https://github.com/<owner>/<repo>/issues/<n>` or `/pull/<n>` into
/// `(repo_slug, number, is_pr)`.
pub fn parse_github_issue_or_pr_url(url: &str) -> Option<(&str, u32, bool)> {
    let rest = url
        .trim()
        .strip_prefix("https://github.com/")
        .or_else(|| url.trim().strip_prefix("http://github.com/"))?;
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    let kind = parts.next()?;
    let is_pr = match kind {
        "issues" => false,
        "pull" => true,
        _ => return None,
    };
    let raw_num = parts.next()?;
    let digits = raw_num.split(['#', '?']).next().filter(|s| !s.is_empty())?;
    let number = digits.parse::<u32>().ok()?;
    let slug_len = owner.len() + 1 + repo.len();
    Some((&rest[..slug_len], number, is_pr))
}

fn is_valid_github_owner_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn is_valid_github_repo_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

fn linkify_github_references_in_line(line: &str, repo_slug: Option<&str>) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let mut in_code = false;
    let mut in_link_bracket = 0usize;
    let mut in_link_paren = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            in_code = !in_code;
            out.push('`');
            i += 1;
            continue;
        }
        if !in_code {
            match bytes[i] {
                b'[' => in_link_bracket += 1,
                b']' if in_link_bracket > 0 => in_link_bracket -= 1,
                b'(' if in_link_paren > 0 || (i > 0 && bytes[i - 1] == b']') => {
                    in_link_paren += 1;
                }
                b')' if in_link_paren > 0 => in_link_paren -= 1,
                _ => {}
            }
        }

        if !in_code && in_link_bracket == 0 && in_link_paren == 0 {
            // Skip bare URLs so `#fragment` inside `https://...#123` is untouched.
            if line[i..].starts_with("https://") || line[i..].starts_with("http://") {
                let mut end = i;
                while end < bytes.len()
                    && !bytes[end].is_ascii_whitespace()
                    && !matches!(bytes[end], b')' | b'>' | b'"' | b'\'')
                {
                    end += 1;
                }
                out.push_str(&line[i..end]);
                i = end;
                continue;
            }

            // Cross-repo reference: `owner/repo#123`.
            let owner_prev_ok = i == 0
                || !matches!(
                    bytes[i - 1],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'/'
                );
            if owner_prev_ok && is_valid_github_owner_byte(bytes[i]) {
                let mut o_end = i;
                while o_end < bytes.len()
                    && o_end - i < 39
                    && is_valid_github_owner_byte(bytes[o_end])
                {
                    o_end += 1;
                }
                if o_end > i
                    && bytes.get(o_end) == Some(&b'/')
                    && bytes
                        .get(o_end + 1)
                        .is_some_and(|&b| is_valid_github_repo_byte(b))
                {
                    let mut r_end = o_end + 1;
                    while r_end < bytes.len()
                        && r_end - (o_end + 1) < 100
                        && is_valid_github_repo_byte(bytes[r_end])
                    {
                        r_end += 1;
                    }
                    if bytes.get(r_end) == Some(&b'#')
                        && bytes.get(r_end + 1).is_some_and(u8::is_ascii_digit)
                    {
                        let mut n_end = r_end + 1;
                        while n_end < bytes.len()
                            && n_end - (r_end + 1) < 10
                            && bytes[n_end].is_ascii_digit()
                        {
                            n_end += 1;
                        }
                        let next_ok = n_end == bytes.len()
                            || !matches!(
                                bytes[n_end],
                                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_'
                            );
                        if next_ok {
                            let target_slug = &line[i..r_end];
                            let num = &line[r_end + 1..n_end];
                            out.push_str(&format!(
                                "[{target_slug}#{num}](https://github.com/{target_slug}/issues/{num})"
                            ));
                            i = n_end;
                            continue;
                        }
                    }
                }
            }

            // Same-repo reference: `#123`.
            if bytes[i] == b'#'
                && let Some(slug) = repo_slug
            {
                let prev_ok = i == 0
                    || !matches!(
                        bytes[i - 1],
                        b'a'..=b'z'
                            | b'A'..=b'Z'
                            | b'0'..=b'9'
                            | b'_'
                            | b'&'
                            | b'#'
                            | b'/'
                    );
                if prev_ok && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    let mut n_end = i + 1;
                    while n_end < bytes.len()
                        && n_end - (i + 1) < 10
                        && bytes[n_end].is_ascii_digit()
                    {
                        n_end += 1;
                    }
                    let next_ok = n_end == bytes.len()
                        || !matches!(
                            bytes[n_end],
                            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_'
                        );
                    if next_ok {
                        let num = &line[i + 1..n_end];
                        out.push_str(&format!("[#{num}](https://github.com/{slug}/issues/{num})"));
                        i = n_end;
                        continue;
                    }
                }
            }
        }

        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_html_block_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with('<')
        && trimmed
            .as_bytes()
            .get(1)
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'/')
}

/// Converts single newlines within prose paragraphs, blockquotes, and list items into
/// CommonMark hard line breaks (`  \n`), matching GitHub's issue/PR comment rendering.
fn apply_github_hard_breaks(src: &str) -> String {
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out = String::with_capacity(src.len() + lines.len() * 2);
    let mut in_fence: Option<(u8, usize)> = None;

    for (i, &line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);

        if let Some((fch, flen)) = in_fence {
            if is_fence_close(line, fch, flen) {
                in_fence = None;
            }
            continue;
        }
        if let Some(fence) = parse_fence_open(line) {
            in_fence = Some(fence);
            continue;
        }

        let Some(&next) = lines.get(i + 1) else {
            continue;
        };
        if line.trim().is_empty()
            || next.trim().is_empty()
            || line.ends_with("  ")
            || line.ends_with('\\')
            || is_atx_heading(line)
            || is_thematic_break(line)
            || is_table_line(line)
            || is_ref_link_definition(line)
            || is_html_block_line(line)
            || is_setext_underline(next)
            || is_atx_heading(next)
            || is_thematic_break(next)
            || is_table_line(next)
            || is_html_block_line(next)
            || parse_fence_open(next).is_some()
            || parse_top_list_marker(next.trim_start()).is_some()
            || is_blockquote_line(next) != is_blockquote_line(line)
        {
            continue;
        }

        out.push_str("  ");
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

fn parse_markdown_image_at(text: &str) -> Option<(String, String, usize)> {
    let (alt, url, _, consumed) = parse_markdown_image_with_link_at(text, false)?;
    Some((alt, url, consumed))
}

/// Cleans GitHub Markdown, linkifies `#123` references against `repo_slug`, and splits out
/// embedded HTTPS images as separate segments so they can be fetched through Core and clicked to
/// open in the Image Lightbox.
pub fn split_markdown_segments_for_repo(
    src: &str,
    repo_slug: Option<&str>,
) -> Vec<MarkdownSegment> {
    let cleaned = apply_github_hard_breaks(&clean_markdown_source(src));
    let mut segments: Vec<MarkdownSegment> = Vec::new();
    let mut text_buf = String::new();
    let mut in_fence = false;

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

        let line_with_refs =
            linkify_github_references_in_line(&linkify_mentions_in_line(line), repo_slug);
        let mut idx = 0;
        let bytes = line_with_refs.as_bytes();
        while idx < bytes.len() {
            if (bytes[idx] == b'!' || line_with_refs[idx..].starts_with("[!["))
                && let Some((alt, url, consumed)) = parse_markdown_image_at(&line_with_refs[idx..])
            {
                flush_text(&mut text_buf, &mut segments);
                segments.push(MarkdownSegment::Image { alt, url });
                idx += consumed;
                continue;
            }
            let ch = line_with_refs[idx..].chars().next().unwrap_or(' ');
            text_buf.push(ch);
            idx += ch.len_utf8();
        }
        text_buf.push('\n');
    }
    flush_text(&mut text_buf, &mut segments);
    segments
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

fn parse_html_image(attrs: &str) -> Option<(MarkdownSegment, MarkdownImageHints)> {
    let url = extract_attr(attrs, "src");
    if !is_https_url(&url) && !is_local_image_candidate(&url) {
        return None;
    }
    let alt = extract_attr(attrs, "alt").replace(['[', ']', '\n'], "");
    let hints = MarkdownImageHints {
        width: parse_html_dimension(attrs, "width"),
        height: parse_html_dimension(attrs, "height"),
        ..Default::default()
    };
    Some((MarkdownSegment::Image { alt, url }, hints))
}

/// Byte offset of the first `tag` (such as `<img` or `</picture`) in `html`, in any letter case.
fn find_html_tag(html: &str, tag: &str) -> Option<usize> {
    html.match_indices('<')
        .map(|(start, _)| start)
        .find(|start| {
            let end = start + tag.len();
            html.get(*start..end)
                .is_some_and(|found| found.eq_ignore_ascii_case(tag))
                && is_tag_name_boundary(html.as_bytes().get(end).copied())
        })
}

/// The attributes of each `tag` in `html`, in document order.
fn html_tag_attrs<'a>(html: &'a str, tag: &'a str) -> impl Iterator<Item = &'a str> {
    let mut rest = html;
    std::iter::from_fn(move || {
        let start = find_html_tag(rest, tag)? + tag.len();
        let end = start + rest[start..].find('>')?;
        let attrs = &rest[start..end];
        rest = &rest[end + 1..];
        Some(attrs)
    })
}

/// Reads the content of a `<picture>`: its `<img>`, with the first source for each colour scheme.
///
/// Only `prefers-color-scheme` is understood. A source with another condition, or with none, is
/// skipped, so that it never hides the `<img>`. Of a `srcset`, the first URL is used.
fn parse_html_picture(inner: &str) -> Option<(MarkdownSegment, MarkdownImageHints)> {
    if !holds_only_html_tags(inner) {
        return None;
    }
    let (segment, mut hints) = html_tag_attrs(inner, "<img").find_map(parse_html_image)?;
    for attrs in html_tag_attrs(inner, "<source") {
        let media: String = extract_attr(attrs, "media")
            .to_ascii_lowercase()
            .split_whitespace()
            .collect();
        let slot = match media.as_str() {
            "(prefers-color-scheme:dark)" => &mut hints.theme_sources.dark,
            "(prefers-color-scheme:light)" => &mut hints.theme_sources.light,
            _ => continue,
        };
        let srcset = extract_attr(attrs, "srcset");
        let url = srcset
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches(',');
        if slot.is_none() && (is_https_url(url) || is_local_image_candidate(url)) {
            *slot = Some(url.to_string());
        }
    }
    Some((segment, hints))
}

/// Offset of a `<picture>` that `line` opens outside a code span and does not close.
fn unclosed_picture_start(line: &str) -> Option<usize> {
    let mut pos = 0;
    while let Some(start) = find_html_tag(&line[pos..], "<picture").map(|start| pos + start) {
        pos = start + "<picture".len();
        if !is_inside_code_span(line, start) && find_html_tag(&line[pos..], "</picture").is_none() {
            return Some(start);
        }
    }
    None
}

/// Whether `line` has `offset` inside a code span: between two runs of the same number of backticks.
fn is_inside_code_span(line: &str, offset: usize) -> bool {
    let run_len = |at: usize| line[at..].bytes().take_while(|byte| *byte == b'`').count();
    let mut pos = 0;
    while let Some(open) = line[pos..].find('`').map(|found| pos + found) {
        if open >= offset {
            return false;
        }
        let len = run_len(open);
        pos = open + len;
        let mut search = pos;
        while let Some(close) = line[search..].find('`').map(|found| search + found) {
            let close_len = run_len(close);
            search = close + close_len;
            if close_len == len {
                if offset < close {
                    return true;
                }
                pos = search;
                break;
            }
        }
    }
    false
}

/// Whether `html` has nothing but tags and whitespace, so that no text is lost with it.
fn holds_only_html_tags(html: &str) -> bool {
    let mut rest = html.trim_start();
    while !rest.is_empty() {
        let Some(end) = rest.starts_with('<').then(|| rest.find('>')).flatten() else {
            return false;
        };
        rest = rest[end + 1..].trim_start();
    }
    true
}

/// Puts each `<picture>` element on one line, since items are split line by line. An element that is
/// never closed, holds text, or is interrupted by a code fence or another `<picture>`, stays as it
/// is.
fn join_picture_lines(src: &str) -> String {
    let lines: Vec<&str> = src.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut in_fence = false;
    let mut ix = 0;
    while let Some(&line) = lines.get(ix) {
        ix += 1;
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence && let Some(start) = unclosed_picture_start(line) {
            let rest = &lines[ix..];
            let close = rest
                .iter()
                .take_while(|next| {
                    !next.trim_start().starts_with("```")
                        && find_html_tag(next, "<picture").is_none()
                })
                .position(|next| find_html_tag(next, "</picture").is_some());
            if let Some(close) = close {
                let in_quote = line.trim_start().starts_with('>');
                let mut joined = line.to_string();
                for next in &rest[..=close] {
                    let next = next.trim();
                    let quoted = next.strip_prefix('>').filter(|_| in_quote);
                    joined.push(' ');
                    joined.push_str(quoted.unwrap_or(next).trim_start());
                }
                let element = &joined[start..];
                if find_html_tag(element, "</picture")
                    .is_some_and(|end| holds_only_html_tags(&element[..end]))
                {
                    out.push(joined);
                    ix += close + 1;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    out.join("\n")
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

fn opens_centered_block(line: &str) -> bool {
    let lower = line.trim_start().to_ascii_lowercase();
    ["<p", "<div", "<h1", "<h2", "<h3", "<h4", "<h5", "<h6"]
        .iter()
        .any(|tag| {
            lower.strip_prefix(tag).is_some_and(|rest| {
                is_tag_name_boundary(rest.as_bytes().first().copied())
                    && rest.split_once('>').is_some_and(|(attrs, _)| {
                        extract_attr(attrs, "align").eq_ignore_ascii_case("center")
                    })
            })
        })
}

/// Drops the breaks and HTML wrappers around a chunk: beside an image they separate nothing, and
/// a leading break would turn the Markdown after it into raw HTML.
fn trim_edge_breaks(chunk: &str) -> &str {
    let mut chunk = trim_edge_html_wrappers(chunk);
    while let Some(rest) = ["<br>", "<br/>", "<br />"]
        .iter()
        .find_map(|br| chunk.strip_prefix(br).or_else(|| chunk.strip_suffix(br)))
    {
        chunk = trim_edge_html_wrappers(rest.trim());
    }
    chunk
}

fn matching_backtick_span_end(src: &str, start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let tick_len = bytes[start..].iter().take_while(|&&b| b == b'`').count();
    if tick_len == 0 {
        return None;
    }
    let mut i = start + tick_len;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if run == tick_len {
                return Some(i + run);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn matching_inline_code_html_end(src: &str, start: usize) -> Option<usize> {
    const TAGS: [&str; 4] = ["code", "kbd", "samp", "tt"];
    let bytes = src.as_bytes();
    let rest = &src[start..];
    let lower_rest = rest.to_ascii_lowercase();
    for tag in TAGS {
        let open_prefix = format!("<{tag}");
        if lower_rest.starts_with(&open_prefix)
            && is_tag_name_boundary(bytes.get(start + open_prefix.len()).copied())
            && let Some(open_end) = rest[open_prefix.len()..].find('>')
        {
            let content_start = start + open_prefix.len() + open_end + 1;
            let close_needle = format!("</{tag}>");
            let lower_after = src[content_start..].to_ascii_lowercase();
            if let Some(rel_close) = lower_after.find(&close_needle) {
                return Some(content_start + rel_close + close_needle.len());
            }
        }
    }
    None
}

fn wrap_mark_around_inline_code(inner: &str, open: &str, close: &str) -> String {
    let bytes = inner.as_bytes();
    let mut parts: Vec<(bool, &str)> = Vec::new();
    let mut plain_start = 0usize;
    let mut i = 0usize;
    let mut saw_code = false;

    while i < bytes.len() {
        let code_end = if bytes[i] == b'`' {
            matching_backtick_span_end(inner, i)
        } else if bytes[i] == b'<' {
            matching_inline_code_html_end(inner, i)
        } else {
            None
        };
        if let Some(end) = code_end {
            if plain_start < i {
                parts.push((false, &inner[plain_start..i]));
            }
            parts.push((true, &inner[i..end]));
            saw_code = true;
            i = end;
            plain_start = end;
            continue;
        }
        let ch = inner[i..].chars().next().unwrap_or(' ');
        i += ch.len_utf8();
    }
    if !saw_code {
        return format!("{open}{inner}{close}");
    }
    if plain_start < inner.len() {
        parts.push((false, &inner[plain_start..]));
    }

    let mut out = String::with_capacity(inner.len() + open.len() + close.len() + 8);
    for (is_code, part) in parts {
        if is_code {
            out.push_str(part);
            continue;
        }
        let trimmed = part.trim();
        if trimmed.is_empty() {
            out.push_str(part);
            continue;
        }
        let lead_len = part.len() - part.trim_start().len();
        let trail_start = part.trim_end().len();
        out.push_str(&part[..lead_len]);
        out.push_str(open);
        out.push_str(&part[lead_len..trail_start]);
        out.push_str(close);
        out.push_str(&part[trail_start..]);
    }
    out
}

/// Moves inline code spans out of `<mark>...</mark>` and `==...==` highlights.
///
/// `gpui-base`'s `mark_highlight` applies the highlight foreground color after
/// inline code styling, which makes inline code dark on its own dark pill
/// background in dark themes.
fn split_marks_around_inline_code(line: &str) -> String {
    if !line.contains("==") && !contains_ascii_ignore_case(line, "<mark") {
        return line.to_string();
    }
    let bytes = line.as_bytes();
    let lower = line.to_ascii_lowercase();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'`'
            && let Some(end) = matching_backtick_span_end(line, i)
        {
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'='
            && bytes.get(i + 1) == Some(&b'=')
            && bytes.get(i + 2) != Some(&b'=')
            && (i == 0 || bytes[i - 1] != b'=')
        {
            let inner_start = i + 2;
            let mut j = inner_start;
            let mut close_pos = None;
            while j < bytes.len() {
                if bytes[j] == b'`'
                    && let Some(end) = matching_backtick_span_end(line, j)
                {
                    j = end;
                    continue;
                }
                if bytes[j] == b'='
                    && bytes.get(j + 1) == Some(&b'=')
                    && bytes.get(j + 2) != Some(&b'=')
                    && (j == inner_start || bytes[j - 1] != b'=')
                {
                    close_pos = Some(j);
                    break;
                }
                let ch = line[j..].chars().next().unwrap_or(' ');
                j += ch.len_utf8();
            }
            if let Some(end) = close_pos {
                let inner = &line[inner_start..end];
                out.push_str(&wrap_mark_around_inline_code(inner, "==", "=="));
                i = end + 2;
                continue;
            }
        }
        if bytes[i] == b'<'
            && lower[i..].starts_with("<mark")
            && is_tag_name_boundary(bytes.get(i + 5).copied())
            && let Some(rel_open_end) = line[i + 5..].find('>')
        {
            let open_end = i + 5 + rel_open_end;
            let open_tag = &line[i..=open_end];
            let inner_start = open_end + 1;
            let mut j = inner_start;
            let mut close_pos = None;
            while j < bytes.len() {
                if bytes[j] == b'`'
                    && let Some(end) = matching_backtick_span_end(line, j)
                {
                    j = end;
                    continue;
                }
                if bytes[j] == b'<' && lower[j..].starts_with("</mark>") {
                    close_pos = Some(j);
                    break;
                }
                let ch = line[j..].chars().next().unwrap_or(' ');
                j += ch.len_utf8();
            }
            if let Some(end) = close_pos {
                let inner = &line[inner_start..end];
                let close_tag = &line[end..end + "</mark>".len()];
                out.push_str(&wrap_mark_around_inline_code(inner, open_tag, close_tag));
                i = end + "</mark>".len();
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn clean_local_markdown_source_preserving_imgs(src: &str) -> String {
    let normalized = normalize_markdown_source(src);
    let no_comments = strip_html_comments(&normalized);
    let no_dependabot = strip_dependabot_trailer(&no_comments);
    let with_times = replace_relative_times(&no_dependabot);

    let mut lines = Vec::new();
    let mut in_fence = false;
    // A centered block lasts until a blank line. A break in it stays a tag: as a newline it would
    // end the block, and with it the alignment of the text after the break.
    let mut in_html_block = false;
    for line in with_times.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            lines.push(line.to_string());
            continue;
        }
        if trimmed.is_empty() {
            in_html_block = false;
        } else if !in_fence && opens_centered_block(line) {
            in_html_block = true;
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
            let line = split_marks_around_inline_code(line);
            if in_html_block {
                line
            } else {
                line.replace("<br>", "\n")
                    .replace("<br/>", "\n")
                    .replace("<br />", "\n")
            }
        };
        lines.push(cleaned_line);
    }
    lines.join("\n")
}

/// Splits Code workspace Markdown into segments while preserving HTML image size and center-alignment
/// hints (e.g. `<p align="center"><img width="128" height="128" .../></p>`) and the dark and light
/// sources of a `<picture>` (see [`LocalMarkdownItem::segment_for_theme`]).
pub fn split_local_markdown_items(src: &str) -> Vec<LocalMarkdownItem> {
    let cleaned = join_picture_lines(&clean_local_markdown_source_preserving_imgs(src));
    let mut items: Vec<LocalMarkdownItem> = Vec::new();
    let mut text_buf = String::new();
    let mut in_fence = false;
    let mut mermaid_source: Option<String> = None;
    let mut center_stack: Vec<bool> = Vec::new();
    let mut center_depth = 0usize;

    let flush_text = |buf: &mut String, out: &mut Vec<LocalMarkdownItem>| {
        let trimmed = trim_edge_breaks(buf);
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
                let html_image = if rest_lower.starts_with("<img")
                    && is_tag_name_boundary(bytes.get(idx + 4).copied())
                    && let Some(end) = rest_raw[4..].find('>')
                {
                    parse_html_image(&rest_raw[4..4 + end]).map(|image| (image, 4 + end + 1))
                } else if rest_lower.starts_with("<picture")
                    && is_tag_name_boundary(bytes.get(idx + 8).copied())
                    && !is_inside_code_span(&line_with_mentions, idx)
                    && let Some(close) = find_html_tag(rest_raw, "</picture")
                    && let Some(end) = rest_raw[close..].find('>')
                {
                    parse_html_picture(&rest_raw[..close]).map(|image| (image, close + end + 1))
                } else {
                    None
                };
                if let Some(((segment, hints), consumed)) = html_image {
                    let (stripped_anchor, link_href) = strip_trailing_open_anchor(&mut text_buf);
                    if stripped_anchor {
                        skip_next_close_anchor = true;
                    }
                    flush_text(&mut text_buf, &mut items);
                    items.push(LocalMarkdownItem {
                        segment,
                        image_hints: MarkdownImageHints {
                            centered: center_depth > 0,
                            link_href,
                            ..hints
                        },
                        centered_links: None,
                    });
                    idx += consumed;
                    continue;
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
                        centered: center_depth > 0,
                        link_href,
                        ..Default::default()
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

fn markdown_cache_key(trimmed: &str, repo_slug: Option<&str>) -> String {
    match repo_slug {
        Some(slug) => format!("{slug}\0{trimmed}"),
        None => trimmed.to_string(),
    }
}

fn cached_markdown_segments(trimmed: &str, repo_slug: Option<&str>) -> Arc<[MarkdownSegment]> {
    // `<relative-time>` renders relative to wall-clock `now`, so bypass the static segment cache.
    if contains_ascii_ignore_case(trimmed, "<relative-time") {
        return Arc::from(split_markdown_segments_for_repo(trimmed, repo_slug));
    }
    static CACHE: OnceLock<Mutex<MarkdownSegmentCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(MarkdownSegmentCache::new()));
    let key = markdown_cache_key(trimmed, repo_slug);
    if let Some(hit) = cache.lock_recover().get(&key) {
        return hit;
    }
    let segments: Arc<[MarkdownSegment]> =
        Arc::from(split_markdown_segments_for_repo(trimmed, repo_slug));
    cache.lock_recover().insert(key, Arc::clone(&segments));
    segments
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
pub fn cached_local_markdown_items(source: &str) -> Arc<[LocalMarkdownItem]> {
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

/// Cleans GitHub Markdown and splits it into virtualizable top-level blocks and images,
/// linkifying `#123` references against `repo_slug`.
pub fn split_markdown_blocks_for_repo(src: &str, repo_slug: Option<&str>) -> Vec<MarkdownBlock> {
    let segments = split_markdown_segments_for_repo(src, repo_slug);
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

/// Returns cached virtualizable Markdown blocks for `body`, linkifying `#123` against `repo_slug`.
pub fn cached_markdown_blocks_for_repo(
    body: &str,
    repo_slug: Option<&str>,
) -> Arc<[MarkdownBlock]> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Arc::from([]);
    }
    if contains_ascii_ignore_case(trimmed, "<relative-time") {
        return Arc::from(split_markdown_blocks_for_repo(trimmed, repo_slug));
    }
    static CACHE: OnceLock<Mutex<MarkdownBlockCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(MarkdownBlockCache::new()));
    let key = markdown_cache_key(trimmed, repo_slug);
    if let Some(hit) = cache.lock_recover().get(&key) {
        return hit;
    }
    let blocks: Arc<[MarkdownBlock]> =
        Arc::from(split_markdown_blocks_for_repo(trimmed, repo_slug));
    cache.lock_recover().insert(key, Arc::clone(&blocks));
    blocks
}

/// The theme colors the component `TextView` would apply, on the base style.
///
/// The component `TextViewStyle` cannot refine headings beyond their size, so Markdown that needs
/// GitHub's rule under headings renders through the base `TextView` with this style.
/// Copied from the private `base_text_view_style` in gpui-component 1.2.0 (`src/text/mod.rs`):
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
    let heading = StyleRefinement::default().text_size(size).font_semibold();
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
                1 => 1.5,
                2 => 1.3,
                3 => 1.15,
                4 => 1.0,
                5 => 0.9,
                _ => 0.85,
            };
            let heading = heading_style(level, base_font * scale, rule);
            // Each top-level block renders on its own here, so headings need their own top room.
            if level > 2 {
                heading.mt(px(4.0))
            } else {
                heading.mt(px(8.0))
            }
        })
}

/// Obsidian-inspired reading typography and surface styles for Code workspace Markdown previews.
/// `tables` is what a table wider than the preview does.
pub fn obsidian_markdown_text_view_style(
    tables: MarkdownTablesOption,
    cx: &App,
) -> BaseTextViewStyle {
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
    let mut table_cell = StyleRefinement::default().px_3().py_2();
    match tables {
        MarkdownTablesOption::Scroll => table.overflow.x = Some(Overflow::Scroll),
        // Without scrolling, the text view stops shrinking a column at 4rem and clips the columns
        // that no longer fit. With no minimum a column shrinks to its cell padding, so only a
        // table with dozens of columns is still clipped.
        MarkdownTablesOption::Wrap => table_cell = table_cell.min_w_0(),
    }

    let table_head = StyleRefinement::default()
        .bg(palette.surface)
        .text_color(palette.text_bright)
        .font_semibold();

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

pub fn obsidian_inline_code_style(cx: &App) -> StyleRefinement {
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

pub fn obsidian_blockquote_style(cx: &App) -> StyleRefinement {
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

pub fn obsidian_list_style(cx: &App) -> StyleRefinement {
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
pub fn obsidian_markdown_extensions() -> MarkdownExtensions {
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
pub struct ShieldsBadge {
    pub label: Option<String>,
    pub message: String,
    pub color: Hsla,
    pub label_color: Option<Hsla>,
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

pub fn parse_shields_badge(raw_url: &str) -> Option<ShieldsBadge> {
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

/// A Shields.io badge of a repository's latest release
/// (`img.shields.io/github/v/release/<owner>/<repo>`), whose message is read from GitHub.
#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseBadge {
    /// `owner/repo`.
    pub repo: String,
    label: Option<String>,
    color: Option<Hsla>,
    label_color: Option<Hsla>,
}

impl ReleaseBadge {
    /// The badge to draw for what is known of the release.
    pub fn with_tag(&self, tag: &ReleaseTag) -> ShieldsBadge {
        let grey = || rgb(0x9f9f9f).into();
        let (message, color) = match tag {
            ReleaseTag::Loading => ("…".to_string(), grey()),
            ReleaseTag::Unavailable => ("unavailable".to_string(), grey()),
            ReleaseTag::Tag(tag) => {
                // Shields.io puts a `v` before a tag that starts with its number.
                let message = if tag.starts_with(|ch: char| ch.is_ascii_digit()) {
                    format!("v{tag}")
                } else {
                    tag.clone()
                };
                let color = self.color.unwrap_or_else(|| rgb(0x007ec6).into());
                (message, color)
            }
        };
        ShieldsBadge {
            label: self.label.clone(),
            message,
            color,
            label_color: self.label_color,
        }
    }
}

/// Parses a latest release badge. One that asks for another release than the latest (pre-releases,
/// a filter, another order) is not one Oxide can draw.
pub fn parse_release_badge(raw_url: &str) -> Option<ReleaseBadge> {
    let parsed = url::Url::parse(raw_url).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("img.shields.io") {
        return None;
    }
    let spec = parsed.path().strip_prefix("/github/v/release/")?;
    let (owner, repo) = spec.strip_suffix(".svg").unwrap_or(spec).split_once('/')?;
    let is_name = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !is_name(owner) || !is_name(repo) {
        return None;
    }
    let mut badge = ReleaseBadge {
        repo: format!("{owner}/{repo}"),
        label: Some("release".to_string()),
        color: None,
        label_color: None,
    };
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "label" => badge.label = (!value.is_empty()).then(|| value.into_owned()),
            "color" => badge.color = parse_shields_color(&value),
            "labelColor" => badge.label_color = parse_shields_color(&value),
            "include_prereleases" | "filter" | "sort" | "display_name" => return None,
            _ => {}
        }
    }
    Some(badge)
}

/// The text and shadow colors Shields.io draws on `bg`.
fn badge_text_colors(bg: Hsla) -> (Hsla, Hsla) {
    let rgba = bg.to_rgb();
    let brightness = 0.299 * rgba.r + 0.587 * rgba.g + 0.114 * rgba.b;
    let (text, shadow): (Hsla, Hsla) = if brightness > 0.69 {
        (rgb(0x333333).into(), rgb(0xcccccc).into())
    } else {
        (rgb(0xffffff).into(), rgb(0x010101).into())
    };
    (text, shadow.opacity(0.3))
}

pub type BadgeClickHandler = Box<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static>;

/// One half of a badge: its text with the shadow under it, on `bg` with the light falling from
/// the top. Each half rounds its own outer corners, since clipping does not follow a radius.
fn render_badge_half(text: &str, bg: Hsla, first: bool, last: bool) -> gpui_kit::Div {
    let radius = px(3.0);
    let (color, shadow) = badge_text_colors(bg);
    let light: Hsla = rgb(0xbbbbbb).into();
    let dark: Hsla = rgb(0x000000).into();
    let text = SharedString::from(text.to_string());
    let rounded = |el: gpui_kit::Div| {
        el.when(first, |el| el.rounded_l(radius))
            .when(last, |el| el.rounded_r(radius))
    };
    rounded(h_flex())
        .relative()
        .h_full()
        .px(px(6.0))
        .items_center()
        .bg(bg)
        .child(rounded(div()).absolute().inset_0().bg(linear_gradient(
            180.,
            linear_color_stop(light.opacity(0.1), 0.),
            linear_color_stop(dark.opacity(0.1), 1.),
        )))
        .child(
            div()
                .relative()
                .whitespace_nowrap()
                .text_color(color)
                .child(
                    div()
                        .absolute()
                        .top(px(1.0))
                        .left_0()
                        .text_color(shadow)
                        .child(text.clone()),
                )
                .child(text),
        )
}

/// Draws a badge as Shields.io does, so a README looks here as it does on GitHub. The colors are
/// the badge's own in both themes.
pub fn render_shields_badge(
    id: SharedString,
    alt: &str,
    badge: &ShieldsBadge,
    on_click: Option<BadgeClickHandler>,
) -> AnyElement {
    let text = match &badge.label {
        Some(label) => format!("{label}: {}", badge.message),
        None => badge.message.clone(),
    };
    let accessible = if alt.trim().is_empty() {
        text
    } else {
        alt.to_string()
    };
    let label_bg = badge.label_color.unwrap_or_else(|| rgb(0x555555).into());
    let has_label = badge.label.is_some();

    h_flex()
        .id(id)
        .test_support()
        .aria_label(accessible)
        .flex_none()
        .h(px(20.0))
        .text_size(px(11.0))
        .line_height(px(14.0))
        .when_some(on_click, |el, handler| {
            el.cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .on_click(move |ev, window, cx| handler(ev, window, cx))
        })
        .when_some(badge.label.as_ref(), |el, label| {
            el.child(render_badge_half(label, label_bg, true, false))
        })
        .child(render_badge_half(
            &badge.message,
            badge.color,
            !has_label,
            true,
        ))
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
    let on_link_click = md.on_link_click.clone();
    let blockquote_style = obsidian_blockquote_style(cx);
    let extensions = obsidian_markdown_extensions();
    let tv = if let Some(cache) = &md.text_views {
        let state = cache.borrow_mut().get_or_create(seg_id, chunk, cx);
        BaseTextView::new(&state)
    } else {
        BaseTextView::markdown(seg_id, chunk.clone())
    }
    .style(md_style)
    .blockquote_style(blockquote_style)
    .markdown_extensions(extensions)
    .selectable(true)
    .on_link_click(move |url: &SharedString, _, window, cx| {
        if let Some(handler) = &on_link_click {
            handler(url.to_string(), window, cx);
        } else {
            open_external_link(url.as_ref(), window, cx);
        }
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

pub fn render_markdown_image(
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
        request_cached_image_for_target(
            GithubTarget::Project(pid),
            url.clone(),
            fetch_url.clone(),
            cx,
        );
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
            let on_github = md.on_github;
            let img_id = SharedString::from(format!("{base_id}-img-{seg_idx}"));
            let image_element_id = format!("{img_id}-content");
            let origin = ImageOrigin::default();
            let probe = origin.probe(format!("{img_id}-origin"));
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
            let label = if alt_for_click.trim().is_empty() {
                "View image full size".to_string()
            } else {
                format!("View {} full size", alt_for_click)
            };
            let button = viewer_button(img_id, label, cx)
                .w_full()
                .when_some(button_max_w, |btn, max_w| btn.max_w(max_w))
                .on_click(move |_, window, cx| {
                    let lightbox = ImageLightbox::new(Arc::clone(&img_for_click), natural_size)
                        .caption(alt_for_click.clone())
                        .origin(origin.clone());
                    let lightbox = if on_github {
                        lightbox.browser_url(url_for_click.clone())
                    } else {
                        lightbox
                    };
                    lightbox.open(window, cx);
                })
                .child(image_content)
                .child(probe);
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
            if let Some(badge) = parse_shields_badge(&url) {
                let on_open_external_link = Rc::clone(&md.on_open_external_link);
                let open_url = url.clone();
                return render_shields_badge(
                    SharedString::from(format!("{base_id}-badge-{seg_idx}")),
                    &alt,
                    &badge,
                    Some(Box::new(move |_, window, cx| {
                        on_open_external_link(open_url.clone(), window, cx);
                    })),
                );
            }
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
                                retry_cached_image_for_target(
                                    GithubTarget::Project(pid),
                                    retry_url.clone(),
                                    retry_fetch.clone(),
                                    cx,
                                );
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
    let segments = cached_markdown_segments(trimmed, md.repo_slug);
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
        .line_height(px(14.0))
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

    /// The segments a Code workspace preview draws for `src`.
    fn local_segments(src: &str) -> Vec<MarkdownSegment> {
        split_local_markdown_items(src)
            .into_iter()
            .map(|item| item.segment)
            .collect()
    }

    #[test]
    fn markdown_segment_identity_survives_unrelated_insertions() {
        let before = local_segments(
            "# Guide\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n![Diagram](./diagram.png)\n",
        );
        let before_ids = markdown_segment_ids(&before);
        let after = local_segments(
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

        let duplicates = local_segments(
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
        let segs = split_markdown_segments_for_repo(src, None);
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
        let local = local_segments(source);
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

        let github = split_markdown_segments_for_repo(source, None);
        assert!(!github.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Image { url, .. } if !is_https_url(url)
        )));
    }

    #[test]
    fn local_markdown_extracts_mermaid_fences_without_changing_github_markdown() {
        let source = "Before\n\n```mermaid\nflowchart LR\n  A[\"one<br/>two\"] -.-> B[(Store)]\n```\n\nAfter\n\n```rust\nlet br = \"<br/>\";\n```\n";
        let local = local_segments(source);
        assert!(local.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Mermaid { source }
                if source == "flowchart LR\n  A[\"one<br/>two\"] -.-> B[(Store)]"
        )));
        assert!(local.iter().any(|segment| matches!(
            segment,
            MarkdownSegment::Text(text) if text.contains("let br = \"<br/>\";")
        )));

        let github = split_markdown_segments_for_repo(source, None);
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
        let blocks = split_markdown_blocks_for_repo(src, None);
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
        let segments = split_markdown_segments_for_repo(src, None);
        assert_eq!(segments.len(), 1);
        let MarkdownSegment::Text(text) = &segments[0] else {
            panic!("expected text segment");
        };
        assert!(text.contains("[^1]: Footnote text"));
        assert!(!text.contains("[vc]: https://example.com"));

        let blocks = split_markdown_blocks_for_repo(src, None);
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

    /// The image URLs `src` shows in Oxide Dark and in Oxide Light.
    fn image_urls_by_theme(src: &str) -> (Vec<String>, Vec<String>) {
        let items = split_local_markdown_items(src);
        let urls = |is_dark| {
            items
                .iter()
                .filter_map(|item| match item.segment_for_theme(is_dark) {
                    MarkdownSegment::Image { url, .. } => Some(url),
                    _ => None,
                })
                .collect()
        };
        (urls(true), urls(false))
    }

    #[test]
    fn local_picture_takes_the_source_of_the_theme_and_the_hints_of_its_img() {
        let src = r#"
<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/light.svg" />
    <img width="270" height="84" alt="Oxide" src="assets/neutral.svg" />
  </picture>
</p>

After
"#;
        let items = split_local_markdown_items(src);
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(
            items[0].segment_for_theme(true),
            MarkdownSegment::Image {
                alt: "Oxide".to_string(),
                url: "assets/dark.svg".to_string(),
            }
        );
        assert_eq!(
            items[0].segment_for_theme(false),
            MarkdownSegment::Image {
                alt: "Oxide".to_string(),
                url: "assets/light.svg".to_string(),
            }
        );
        assert_eq!(items[0].image_hints.width, Some(270));
        assert_eq!(items[0].image_hints.height, Some(84));
        assert!(items[0].image_hints.centered);
        assert_eq!(items[1].segment, MarkdownSegment::Text("After".into()));
    }

    #[test]
    fn local_picture_shows_its_img_when_no_source_matches_the_theme() {
        for (sources, dark, light) in [
            ("", "img.png", "img.png"),
            (
                r#"<source media="(prefers-color-scheme: dark)" srcset="dark.png">"#,
                "dark.png",
                "img.png",
            ),
            (
                r#"<source media="(min-width: 600px)" srcset="wide.png">"#,
                "img.png",
                "img.png",
            ),
            (
                r#"<source media="(prefers-color-scheme: dark) and (min-width: 600px)" srcset="wide.png">"#,
                "img.png",
                "img.png",
            ),
            (
                r#"<source type="image/avif" srcset="modern.avif">"#,
                "img.png",
                "img.png",
            ),
            (
                r#"<source media="(prefers-color-scheme: light)" srcset="">"#,
                "img.png",
                "img.png",
            ),
            (
                r#"<source media="(min-width: 1px)" srcset="wide.png"><source srcset='light.png 2x, big.png 3x' media='(PREFERS-COLOR-SCHEME:light)'><source media="(prefers-color-scheme: light)" srcset="second.png">"#,
                "img.png",
                "light.png",
            ),
        ] {
            let src = format!(r#"<picture>{sources}<img src="img.png"></picture>"#);
            assert_eq!(
                image_urls_by_theme(&src),
                (vec![dark.to_string()], vec![light.to_string()]),
                "{src}"
            );
        }
    }

    #[test]
    fn local_picture_reads_tags_split_over_lines_and_keeps_the_text_around_it() {
        let src = "Before\n<PICTURE>\n  <source\n    media=\"(prefers-color-scheme: dark)\"\n    srcset=\"dark.png\"\n  />\n\n  <img\n    alt=\"Logo\"\n    src=\"img.png\"\n  />\n</PICTURE> after\n\nLast";
        assert_eq!(
            image_urls_by_theme(src),
            (vec!["dark.png".to_string()], vec!["img.png".to_string()])
        );
        let texts: Vec<_> = split_local_markdown_items(src)
            .into_iter()
            .filter_map(|item| match item.segment {
                MarkdownSegment::Text(text) => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["Before", "after\n\nLast"]);
    }

    #[test]
    fn local_picture_split_over_lines_in_a_quote_follows_the_theme() {
        let src = "> <picture>\n>   <source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\n>   <img src=\"img.png\">\n> </picture>";
        assert_eq!(
            image_urls_by_theme(src),
            (vec!["dark.png".to_string()], vec!["img.png".to_string()])
        );
    }

    #[test]
    fn local_picture_in_code_or_never_closed_swallows_nothing() {
        let picture = r#"<picture><source media="(prefers-color-scheme: dark)" srcset="dark.png"><img src="img.png"></picture>"#;

        let fenced = format!("```html\n{picture}\n```");
        assert_eq!(image_urls_by_theme(&fenced), (vec![], vec![]));

        let mentioned = format!("Use `<picture>` here.\n\nMiddle\n\n{picture}");
        let items = split_local_markdown_items(&mentioned);
        assert_eq!(
            items[0].segment,
            MarkdownSegment::Text("Use `<picture>` here.\n\nMiddle".into())
        );
        assert_eq!(
            image_urls_by_theme(&mentioned),
            (vec!["dark.png".to_string()], vec!["img.png".to_string()])
        );

        for src in [
            "<picture>\n\n# Title\n\nMiddle\n\n<img src=\"img.png\">\n\nClose it with `</picture>` please.",
            "<picture>\n\nMiddle\n\n<img src=\"img.png\">\n</picture>",
            "Write ``<picture>`` Middle <img src=\"img.png\"> then ``</picture>``.",
        ] {
            assert_eq!(
                image_urls_by_theme(src),
                (vec!["img.png".to_string()], vec!["img.png".to_string()]),
                "{src}"
            );
            assert!(
                split_local_markdown_items(src).iter().any(|item| {
                    matches!(&item.segment, MarkdownSegment::Text(text) if text.contains("Middle"))
                }),
                "{src}"
            );
        }

        let shown_as_code = format!("Write ``{picture}`` here.");
        assert_eq!(
            image_urls_by_theme(&shown_as_code),
            (vec!["img.png".to_string()], vec!["img.png".to_string()]),
            "an `<img>` in a code span is still read, its `<picture>` is not"
        );

        let unclosed = format!("<picture>\n\nMiddle\n\n{picture}");
        assert_eq!(
            image_urls_by_theme(&unclosed),
            (vec!["dark.png".to_string()], vec!["img.png".to_string()])
        );
        assert!(split_local_markdown_items(&unclosed).iter().any(|item| {
            matches!(&item.segment, MarkdownSegment::Text(text) if text.contains("Middle"))
        }));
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
    fn a_break_in_a_centered_paragraph_keeps_the_text_after_it_centered() {
        let items = split_local_markdown_items(
            "<p align=\"center\">\n  <strong>Title</strong><br />\n  Subtitle\n</p>\n\nOne<br>two\n",
        );
        let texts: Vec<&str> = items
            .iter()
            .filter_map(|item| match &item.segment {
                MarkdownSegment::Text(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            [
                "<p align=\"center\">\n  <strong>Title</strong><br />\n  Subtitle\n</p>",
                "One\ntwo",
            ]
        );
    }

    #[test]
    fn breaks_beside_images_leave_no_segment_and_no_raw_markdown() {
        let texts = |src: &str| -> Vec<String> {
            split_local_markdown_items(src)
                .iter()
                .filter_map(|item| match &item.segment {
                    MarkdownSegment::Text(text) => Some(text.trim().to_string()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            texts("<img src=\"a.png\"><br>\n## Title **one**\n"),
            ["## Title **one**"]
        );
        assert_eq!(
            texts("<a href=\"x\"><img src=\"a.png\"></a><br>\nText **one** [two](x)\n"),
            ["Text **one** [two](x)"]
        );
        let badges =
            "<p align=\"center\">\n<img src=\"a.png\"><br/>\n<img src=\"b.png\"><br/>\n</p>\n";
        assert!(texts(badges).is_empty(), "{:?}", texts(badges));
    }

    #[test]
    fn release_badges_show_the_tag_as_shields_io_does() {
        let url = "https://img.shields.io/github/v/release/getoxide/oxide?label=release";
        let badge = parse_release_badge(url).expect("release badge");
        assert_eq!(badge.repo, "getoxide/oxide");

        let drawn = badge.with_tag(&ReleaseTag::Tag("v1.0.7".into()));
        assert_eq!(drawn.label.as_deref(), Some("release"));
        assert_eq!(drawn.message, "v1.0.7");
        assert_eq!(drawn.color, rgb(0x007ec6).into());
        let bare = badge.with_tag(&ReleaseTag::Tag("1.0.7".into()));
        assert_eq!(bare.message, "v1.0.7");
        let missing = badge.with_tag(&ReleaseTag::Unavailable);
        assert_eq!(missing.message, "unavailable");

        for other in [
            "https://img.shields.io/github/v/release/getoxide/oxide?include_prereleases",
            "https://img.shields.io/github/v/release/getoxide",
            "https://img.shields.io/github/v/release/a/b/c",
            "https://img.shields.io/github/stars/getoxide/oxide",
            "https://example.com/github/v/release/getoxide/oxide",
        ] {
            assert!(parse_release_badge(other).is_none(), "{other}");
        }
    }

    #[test]
    fn real_readme_header_follows_the_theme_and_keeps_consecutive_badges() {
        let readme = include_str!("../../../../README.md");
        let items = split_local_markdown_items(readme);
        assert!(matches!(
            &items[0].segment,
            MarkdownSegment::Image { url, .. } if url == "assets/readme/oxide-header.svg"
        ));
        assert_eq!(
            items[0].image_hints,
            MarkdownImageHints {
                width: Some(270),
                height: Some(84),
                centered: true,
                link_href: None,
                theme_sources: ImageThemeSources {
                    dark: Some("assets/readme/oxide-header-dark.svg".to_string()),
                    light: Some("assets/readme/oxide-header-light.svg".to_string()),
                },
            }
        );

        let badge_start = items
            .iter()
            .position(|item| {
                matches!(
                    &item.segment,
                    MarkdownSegment::Image { url, .. } if parse_release_badge(url).is_some()
                )
            })
            .expect("release badge");
        assert_eq!(
            items[badge_start].image_hints.link_href.as_deref(),
            Some("https://github.com/getoxide/oxide/releases/latest")
        );
        assert_eq!(items[badge_start + 1].image_hints.link_href, None);
        for offset in 0..2 {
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
        assert_eq!(hrefs, vec!["#install", "#features", "https://getoxide.dev"]);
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
        let styles: [fn(&App) -> BaseTextViewStyle; 2] = [github_markdown_text_view_style, |cx| {
            obsidian_markdown_text_view_style(MarkdownTablesOption::Scroll, cx)
        }];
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
        let blocks = split_markdown_blocks_for_repo(raw, None);
        assert_eq!(blocks.len(), 1);
        let MarkdownBlock::Text { markdown, .. } = &blocks[0] else {
            panic!("expected text block");
        };
        assert_eq!(
            markdown.as_ref(),
            "Line 1  \nLine 2  \nLine 3  \n\tindentedbellbsvtffescdel"
        );
    }

    #[test]
    fn github_hard_breaks_preserve_single_newlines_and_skip_code_and_tables() {
        let raw = "Closes #915\nCloses #916\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\n| A | B |\n| - | - |\n| 1 | 2 |";
        let blocks = split_markdown_blocks_for_repo(raw, Some("getoxide/oxide"));
        assert_eq!(blocks.len(), 3);
        let MarkdownBlock::Text { markdown: p, .. } = &blocks[0] else {
            panic!("expected paragraph");
        };
        assert_eq!(
            p.as_ref(),
            "Closes [#915](https://github.com/getoxide/oxide/issues/915)  \nCloses [#916](https://github.com/getoxide/oxide/issues/916)"
        );
        let MarkdownBlock::Text { markdown: code, .. } = &blocks[1] else {
            panic!("expected code block");
        };
        assert_eq!(code.as_ref(), "```rust\nlet a = 1;\nlet b = 2;\n```");
        let MarkdownBlock::Text { markdown: tbl, .. } = &blocks[2] else {
            panic!("expected table");
        };
        assert_eq!(tbl.as_ref(), "| A | B |\n| - | - |\n| 1 | 2 |");
    }

    #[test]
    fn linkifies_same_repo_and_cross_repo_references_only_in_prose() {
        let line = "See #42, org/other#99, `#10`, [link #11](https://example.com/#12) and https://github.com/a/b/issues/13#issuecomment-1";
        let linked = linkify_github_references_in_line(line, Some("getoxide/oxide"));
        assert_eq!(
            linked,
            "See [#42](https://github.com/getoxide/oxide/issues/42), [org/other#99](https://github.com/org/other/issues/99), `#10`, [link #11](https://example.com/#12) and https://github.com/a/b/issues/13#issuecomment-1"
        );
    }

    #[test]
    fn parses_github_repo_slug_and_issue_or_pr_urls() {
        assert_eq!(
            github_repo_slug_from_url("https://github.com/getoxide/oxide/pull/915"),
            Some("getoxide/oxide")
        );
        assert_eq!(
            parse_github_issue_or_pr_url("https://github.com/getoxide/oxide/issues/916"),
            Some(("getoxide/oxide", 916, false))
        );
        assert_eq!(
            parse_github_issue_or_pr_url(
                "https://github.com/getoxide/oxide/pull/915#discussion_r1"
            ),
            Some(("getoxide/oxide", 915, true))
        );
        assert_eq!(
            parse_github_issue_or_pr_url("https://example.com/getoxide/oxide/issues/1"),
            None
        );
    }

    #[test]
    fn splits_highlights_around_inline_code_without_breaking_fences() {
        for (input, expected) in [
            (
                "==`bash -p` *(privileged mode)*==",
                "`bash -p` ==*(privileged mode)*==",
            ),
            (
                "<mark>`bash -p` *(privileged mode)*</mark>",
                "`bash -p` <mark>*(privileged mode)*</mark>",
            ),
            (
                "==Usa `mount` per verificare==",
                "==Usa== `mount` ==per verificare==",
            ),
            (
                "<mark style=\"background: yellow\"><code>ls -la</code> list</mark>",
                "<code>ls -la</code> <mark style=\"background: yellow\">list</mark>",
            ),
            ("==`only code`==", "`only code`"),
            ("==no code here==", "==no code here=="),
            ("`==not a mark==`", "`==not a mark==`"),
            ("a === b", "a === b"),
            ("==``a `b` c`` tail==", "``a `b` c`` ==tail=="),
        ] {
            assert_eq!(split_marks_around_inline_code(input), expected, "{input}");
        }

        let fenced = "```md\n==`bash -p` mode==\n```\n\n==`bash -p` mode==";
        let items = split_local_markdown_items(fenced);
        let joined: String = items
            .iter()
            .filter_map(|item| match &item.segment {
                MarkdownSegment::Text(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("```md\n==`bash -p` mode==\n```"),
            "{joined}"
        );
        assert!(joined.contains("\n\n`bash -p` ==mode=="), "{joined}");
    }
}
