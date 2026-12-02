//! GitHub-flavored Markdown cleaning, image extraction with Lightbox preview,
//! label pills, and compact ISO relative time formatting.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, Hsla, ImageSource, InteractiveElement as _,
    IntoElement as _, ObjectFit, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, div, img, px, rems, rgb,
};
use oxide_core::{LockExt as _, PullRequestLabel, SignedImage};

use super::images::{
    GithubImageCache, ImageEntry, is_github_image_url, open_image_lightbox, request_cached_image,
    resolve_signed_url, retry_cached_image,
};
use crate::assets::LucideIcon;
use crate::theme::{OxideTheme, mix_hsla};
use crate::workspace::model::WorkspaceModel;

/// Context needed to render GitHub Markdown with authenticated private images and external links.
#[derive(Clone)]
pub struct MarkdownContext<'a> {
    pub project_id: Option<u32>,
    pub signed_images: &'a [SignedImage],
    pub workspace_model: Entity<WorkspaceModel>,
}

/// A cleaned segment of GitHub Markdown: either prose/blocks or an embedded image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownSegment {
    Text(String),
    Image { alt: String, url: String },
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

fn clean_markdown_source(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");
    let no_comments = strip_html_comments(&normalized);
    let no_dependabot = strip_dependabot_trailer(&no_comments);
    let with_times = replace_relative_times(&no_dependabot);
    let with_imgs = replace_img_tags_with_markdown(&with_times);

    // Strip link reference definitions (`[vc]: https://...`) and `<br>` tags.
    let mut lines = Vec::new();
    for line in with_imgs.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[')
            && let Some(close) = trimmed.find("]:")
        {
            let after = trimmed[close + 2..].trim();
            if !after.is_empty() && !trimmed[1..close].contains('\n') {
                continue;
            }
        }
        let cleaned_line = line
            .replace("<br>", "\n")
            .replace("<br/>", "\n")
            .replace("<br />", "\n");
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

fn parse_markdown_image_at(text: &str) -> Option<(String, String, usize)> {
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
    if !is_https_url(url) {
        return None;
    }
    let mut consumed = (if linked { 3 } else { 2 }) + close_alt + 2 + close_paren + 1;
    if linked {
        let rest_after = &text[consumed..];
        if let Some(after_link_bracket) = rest_after.strip_prefix("](")
            && let Some(end_href) = after_link_bracket.find(')')
        {
            consumed += 2 + end_href + 1;
        } else {
            return None;
        }
    }
    Some((alt, url.to_string(), consumed))
}

/// Cleans GitHub Markdown and splits out embedded HTTPS images as separate segments so they
/// can be fetched through Core and clicked to open in the Image Lightbox.
pub fn split_markdown_segments(src: &str) -> Vec<MarkdownSegment> {
    let cleaned = clean_markdown_source(src);
    let mut segments: Vec<MarkdownSegment> = Vec::new();
    let mut text_buf = String::new();
    let mut in_fence = false;

    let flush_text = |buf: &mut String, out: &mut Vec<MarkdownSegment>| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            out.push(MarkdownSegment::Text(trimmed.to_string()));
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

        let line_with_mentions = linkify_mentions_in_line(line);
        let mut idx = 0;
        let bytes = line_with_mentions.as_bytes();
        while idx < bytes.len() {
            if (bytes[idx] == b'!' || line_with_mentions[idx..].starts_with("[!["))
                && let Some((alt, url, consumed)) =
                    parse_markdown_image_at(&line_with_mentions[idx..])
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
    flush_text(&mut text_buf, &mut segments);
    segments
}

const MAX_MARKDOWN_CACHE_ENTRIES: usize = 256;

struct MarkdownSegmentCache {
    entries: HashMap<String, Arc<[MarkdownSegment]>>,
    order: VecDeque<String>,
}

impl MarkdownSegmentCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, key: &str) -> Option<Arc<[MarkdownSegment]>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, segments: Arc<[MarkdownSegment]>) {
        if self.entries.contains_key(&key) {
            return;
        }
        if self.entries.len() >= MAX_MARKDOWN_CACHE_ENTRIES
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, segments);
    }
}

fn cached_markdown_segments(trimmed: &str) -> Arc<[MarkdownSegment]> {
    // `<relative-time>` renders relative to wall-clock `now`, so bypass the static segment cache.
    if trimmed.to_ascii_lowercase().contains("<relative-time") {
        return Arc::from(split_markdown_segments(trimmed));
    }
    static CACHE: OnceLock<Mutex<MarkdownSegmentCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(MarkdownSegmentCache::new()));
    if let Some(hit) = cache.lock_recover().get(trimmed) {
        return hit;
    }
    let segments: Arc<[MarkdownSegment]> = Arc::from(split_markdown_segments(trimmed));
    cache
        .lock_recover()
        .insert(trimmed.to_string(), Arc::clone(&segments));
    segments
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

    let palette = OxideTheme::read(cx).palette;
    let fg = cx.theme().foreground;
    let radius = cx.theme().radius;
    let base_font = px(13.0);
    let mut md_style = TextViewStyle::default()
        .paragraph_gap(rems(0.45))
        .heading_font_size(|level, base| match level {
            1 => base * 1.2,
            2 => base * 1.12,
            _ => base * 1.04,
        });
    md_style.heading_base_font_size = base_font;

    let mut children: Vec<AnyElement> = Vec::with_capacity(segments.len());
    for (seg_idx, segment) in segments.iter().enumerate() {
        match segment {
            MarkdownSegment::Text(chunk) => {
                let wm = md.workspace_model.clone();
                let seg_id = SharedString::from(format!("{base_id}-txt-{seg_idx}"));
                let tv = TextView::markdown(seg_id, chunk.clone())
                    .style(md_style.clone())
                    .selectable(true)
                    .on_link_click(move |url: &SharedString, _, window, cx| {
                        wm.update(cx, |m, cx| m.open_external_link(url.as_ref(), window, cx));
                    });
                children.push(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(13.5))
                        .line_height(px(20.0))
                        .text_color(fg)
                        .child(tv)
                        .into_any_element(),
                );
            }
            MarkdownSegment::Image { alt, url } => {
                let alt = alt.clone();
                let url = url.clone();
                let loadable = md.project_id.is_some() && is_github_image_url(&url);
                let fetch_url = resolve_signed_url(&url, md.signed_images).to_string();
                let cache_entry = if loadable {
                    GithubImageCache::try_entity(cx)
                        .and_then(|cache| cache.read(cx).get(&url).cloned())
                } else {
                    None
                };

                if loadable
                    && cache_entry.is_none()
                    && let Some(pid) = md.project_id
                {
                    request_cached_image(pid, url.clone(), fetch_url.clone(), cx);
                }

                let el = match cache_entry {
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
                        div()
                            .id(img_id)
                            .relative()
                            .w_full()
                            .rounded(radius)
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.background)
                            .overflow_hidden()
                            .cursor_pointer()
                            .hover(|s| s.border_color(palette.border_focused))
                            .active(|s| s.opacity(0.88).border_color(palette.accent))
                            .tooltip(|window, cx| {
                                Tooltip::new("Click to view full size").build(window, cx)
                            })
                            .on_click(move |_, window, cx| {
                                open_image_lightbox(
                                    Arc::clone(&img_for_click),
                                    natural_size,
                                    alt_for_click.clone(),
                                    url_for_click.clone(),
                                    wm_for_click.clone(),
                                    window,
                                    cx,
                                );
                            })
                            .child(
                                img(ImageSource::Image(image))
                                    .w_full()
                                    .max_h(px(260.0))
                                    .object_fit(ObjectFit::Contain),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .right(px(6.0))
                                    .bottom(px(6.0))
                                    .px(px(5.0))
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(palette.tint(palette.background, 0.82))
                                    .border_1()
                                    .border_color(palette.border)
                                    .child(
                                        Icon::new(LucideIcon::Maximize2)
                                            .xsmall()
                                            .text_color(palette.text_muted),
                                    ),
                            )
                            .into_any_element()
                    }
                    None if loadable => div()
                        .w_full()
                        .max_w(px(320.0))
                        .h(px(96.0))
                        .rounded(radius)
                        .bg(palette.elevated)
                        .border_1()
                        .border_color(palette.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(if alt.is_empty() {
                            "Loading image…".to_string()
                        } else {
                            format!("Loading {alt}…")
                        })
                        .into_any_element(),
                    Some(ImageEntry::Loading) => div()
                        .w_full()
                        .max_w(px(320.0))
                        .h(px(96.0))
                        .rounded(radius)
                        .bg(palette.elevated)
                        .border_1()
                        .border_color(palette.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(if alt.is_empty() {
                            "Loading image…".to_string()
                        } else {
                            format!("Loading {alt}…")
                        })
                        .into_any_element(),
                    _ => {
                        let wm = md.workspace_model.clone();
                        let open_url = url.clone();
                        let retry_url = url;
                        let retry_fetch = fetch_url;
                        let pid_opt = md.project_id;
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .items_center()
                            .px_2()
                            .py_1()
                            .rounded(radius)
                            .border_1()
                            .border_color(palette.border)
                            .bg(palette.elevated)
                            .child(div().text_xs().text_color(palette.text_muted).child(
                                if alt.is_empty() {
                                    "Image".to_string()
                                } else {
                                    alt
                                },
                            ))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "{base_id}-img-open-{seg_idx}"
                                )))
                                .ghost()
                                .xsmall()
                                .icon(IconName::ExternalLink)
                                .label("Open image")
                                .on_click(
                                    move |_, window, cx| {
                                        wm.update(cx, |m, cx| {
                                            m.open_external_link(&open_url, window, cx)
                                        });
                                    },
                                ),
                            )
                            .when(loadable && pid_opt.is_some(), |row| {
                                let pid = pid_opt.unwrap_or_default();
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "{base_id}-img-retry-{seg_idx}"
                                    )))
                                    .ghost()
                                    .xsmall()
                                    .label("Retry")
                                    .on_click(
                                        move |_, _, cx| {
                                            retry_cached_image(
                                                pid,
                                                retry_url.clone(),
                                                retry_fetch.clone(),
                                                cx,
                                            );
                                        },
                                    ),
                                )
                            })
                            .into_any_element()
                    }
                };
                children.push(el);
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
}
