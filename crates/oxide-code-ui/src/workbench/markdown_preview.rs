//! Drawing the Markdown, Mermaid and split previews.

use super::*;
use crate::preview_state::{MarkdownListEntry, SmoothScrollAnimator};
use gpui_kit::base::text::TextViewState;
use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::{ListState, list};

/// Pre-parsed Markdown preview state cached per tab so 144 Hz scroll repaints
/// do not re-run frontmatter extraction, segment splitting, ID hashing, or
/// table chunking on every frame.
struct CachedMarkdownPreview {
    source_hash: u64,
    source_len: usize,
    source: String,
    is_dark: bool,
    tables_mode: preferences::MarkdownTablesOption,
    metadata: Vec<(String, String)>,
    items: std::sync::Arc<[oxide_ui::widgets::markdown::LocalMarkdownItem]>,
    segments: Vec<MarkdownSegment>,
    segment_ids: Vec<MarkdownSegmentId>,
    table_parts: Vec<Vec<(bool, SharedString)>>,
}

impl CachedMarkdownPreview {
    fn build(
        source: &str,
        source_hash: u64,
        is_dark: bool,
        tables_mode: preferences::MarkdownTablesOption,
    ) -> Self {
        let document = extract_frontmatter(source);
        let items = cached_local_markdown_items(&document.markdown);
        let segments: Vec<MarkdownSegment> = items
            .iter()
            .map(|item| item.segment_for_theme(is_dark))
            .collect();
        let segment_ids = markdown_segment_ids(&segments);
        let table_parts = segments
            .iter()
            .map(|segment| {
                if tables_mode == preferences::MarkdownTablesOption::Scroll
                    && let MarkdownSegment::Text(markdown) = segment
                {
                    let parts = split_markdown_tables(markdown);
                    if parts.iter().any(|(is_table, _)| *is_table) {
                        return parts
                            .into_iter()
                            .map(|(is_table, part)| (is_table, SharedString::from(part)))
                            .collect();
                    }
                }
                Vec::new()
            })
            .collect();
        Self {
            source_hash,
            source_len: source.len(),
            source: source.to_string(),
            is_dark,
            tables_mode,
            metadata: document.metadata,
            items,
            segments,
            segment_ids,
            table_parts,
        }
    }

    fn matches(
        &self,
        source: &str,
        source_hash: u64,
        is_dark: bool,
        tables_mode: preferences::MarkdownTablesOption,
    ) -> bool {
        self.is_dark == is_dark
            && self.tables_mode == tables_mode
            && self.source_hash == source_hash
            && self.source_len == source.len()
            && self.source == source
    }
}

/// Splits `markdown` into ordered `(is_table, chunk, start_line)` pieces: each
/// GFM table (a header row followed by a `|---|` rule, extended over the pipe
/// rows below it) is one `true` piece, and the prose around it is `false`
/// pieces. Empty or whitespace-only pieces are dropped. `start_line` is the
/// 0-based line index in `markdown` where `chunk` begins.
fn split_markdown_tables_with_lines(markdown: &str) -> Vec<(bool, String, usize)> {
    fn is_separator(line: &str) -> bool {
        let trimmed = line.trim();
        trimmed.contains('-')
            && trimmed.contains('|')
            && trimmed
                .chars()
                .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
    }

    let lines: Vec<&str> = markdown.lines().collect();
    let mut chunks: Vec<(bool, String, usize)> = Vec::new();
    let mut plain = String::new();
    let mut plain_start: Option<usize> = None;
    let mut ix = 0;
    while ix < lines.len() {
        let line = lines[ix];
        let starts_table =
            line.contains('|') && lines.get(ix + 1).is_some_and(|next| is_separator(next));
        if !starts_table {
            if plain_start.is_none() {
                plain_start = Some(ix);
            }
            plain.push_str(line);
            plain.push('\n');
            ix += 1;
            continue;
        }
        if !plain.trim().is_empty() {
            chunks.push((false, std::mem::take(&mut plain), plain_start.unwrap_or(0)));
        } else {
            plain.clear();
        }
        plain_start = None;
        let table_start = ix;
        let mut table = String::new();
        // The header row and the rule beneath it.
        for _ in 0..2 {
            table.push_str(lines[ix]);
            table.push('\n');
            ix += 1;
        }
        // The rows below, until a line leaves the table.
        while ix < lines.len() {
            let row = lines[ix];
            if !(row.contains('|') && !row.trim().is_empty()) {
                break;
            }
            table.push_str(row);
            table.push('\n');
            ix += 1;
        }
        chunks.push((true, table, table_start));
    }
    if !plain.trim().is_empty() {
        chunks.push((false, plain, plain_start.unwrap_or(0)));
    }
    chunks
}

/// Splits `markdown` into ordered `(is_table, chunk)` pieces: each GFM table
/// (a header row followed by a `|---|` rule, extended over the pipe rows below
/// it) is one `true` piece, and the prose around it is `false` pieces. Empty
/// or whitespace-only pieces are dropped.
fn split_markdown_tables(markdown: &str) -> Vec<(bool, String)> {
    split_markdown_tables_with_lines(markdown)
        .into_iter()
        .map(|(is_table, chunk, _)| (is_table, chunk))
        .collect()
}

/// Document structure shared when mapping a heading onto the virtualized
/// Markdown preview list.
pub(super) struct MarkdownHeadingContext<'a> {
    pub(super) tab_path: &'a str,
    pub(super) has_metadata: bool,
    pub(super) items: &'a [oxide_ui::widgets::markdown::LocalMarkdownItem],
    pub(super) segments: &'a [MarkdownSegment],
    pub(super) segment_ids: &'a [MarkdownSegmentId],
    pub(super) tables_mode: preferences::MarkdownTablesOption,
    pub(super) project_id: Option<u32>,
}

/// Resolves the virtualized list index, `MarkdownViewCache` key, and local
/// source byte range for a heading found inside `ctx.items`. When `Scroll`-mode
/// tables split a text segment into `TablePart` chunks, this maps the heading
/// onto the exact chunk that painted it instead of looking up the unsplit
/// segment key.
pub(super) fn resolve_markdown_heading_target(
    ctx: &MarkdownHeadingContext<'_>,
    target_segment_id: MarkdownSegmentId,
    source_range: Range<usize>,
) -> Option<(usize, SharedString, Range<usize>)> {
    let mut list_ix = usize::from(ctx.has_metadata);
    let mut idx = 0usize;
    while idx < ctx.items.len() {
        if ctx.items[idx].centered_links.is_some() {
            list_ix += 1;
            idx += 1;
            continue;
        }
        match &ctx.segments[idx] {
            MarkdownSegment::Text(markdown) => {
                let base_key = format!(
                    "code-markdown-preview:{}:{}",
                    ctx.tab_path,
                    ctx.segment_ids[idx].key()
                );
                let parts = if ctx.tables_mode == preferences::MarkdownTablesOption::Scroll {
                    let split = split_markdown_tables_with_lines(markdown);
                    if split.iter().any(|(is_table, _, _)| *is_table) {
                        split
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                if parts.is_empty() {
                    if ctx.segment_ids[idx] == target_segment_id {
                        return Some((list_ix, SharedString::from(base_key), source_range));
                    }
                    list_ix += 1;
                } else {
                    if ctx.segment_ids[idx] == target_segment_id {
                        let line_start = markdown[..source_range.start]
                            .rfind('\n')
                            .map_or(0, |pos| pos + 1);
                        let col_start = source_range.start - line_start;
                        let heading_len = source_range.end - source_range.start;
                        let heading_line_ix = markdown[..source_range.start]
                            .bytes()
                            .filter(|&b| b == b'\n')
                            .count();
                        for (part_ix, (_, chunk, chunk_start_line)) in parts.iter().enumerate() {
                            let chunk_lines = chunk.lines().count();
                            let chunk_end_line = chunk_start_line + chunk_lines;
                            if heading_line_ix >= *chunk_start_line
                                && heading_line_ix < chunk_end_line
                            {
                                let rel_line_ix = heading_line_ix - *chunk_start_line;
                                let local_line_start = if rel_line_ix == 0 {
                                    0
                                } else {
                                    chunk
                                        .bytes()
                                        .enumerate()
                                        .filter(|&(_, b)| b == b'\n')
                                        .nth(rel_line_ix - 1)
                                        .map_or(0, |(pos, _)| pos + 1)
                                };
                                let local_start = local_line_start + col_start;
                                let local_end = (local_start + heading_len).min(chunk.len());
                                return Some((
                                    list_ix + part_ix,
                                    SharedString::from(format!("{base_key}:{part_ix}")),
                                    local_start..local_end,
                                ));
                            }
                        }
                    }
                    list_ix += parts.len();
                }
                idx += 1;
            }
            MarkdownSegment::Image { url, .. } if is_inline_remote_item(url, ctx.project_id) => {
                while idx < ctx.items.len()
                    && let MarkdownSegment::Image { url, .. } = &ctx.segments[idx]
                    && is_inline_remote_item(url, ctx.project_id)
                {
                    idx += 1;
                }
                list_ix += 1;
            }
            MarkdownSegment::Image { .. } | MarkdownSegment::Mermaid { .. } => {
                list_ix += 1;
                idx += 1;
            }
        }
    }
    None
}

/// Formats a hovered Markdown link destination for the browser-style status
/// pill in the bottom-left corner of the preview.
pub(super) fn format_hovered_markdown_link(markdown_path: &str, href: &str) -> SharedString {
    match normalize_markdown_link(markdown_path, href) {
        Some(MarkdownLink::External(url)) => SharedString::from(url),
        Some(MarkdownLink::File(path)) => match href.trim().split_once('#') {
            Some((_, fragment)) if !fragment.is_empty() => {
                SharedString::from(format!("{path}#{fragment}"))
            }
            _ => SharedString::from(path),
        },
        Some(MarkdownLink::Anchor(slug)) => {
            if slug.is_empty() {
                SharedString::from("#")
            } else {
                SharedString::from(format!("#{slug}"))
            }
        }
        None => SharedString::from(href.trim().to_string()),
    }
}

/// Scrolls a Markdown preview so that `line`, in window coordinates, is at its top.
pub(super) fn scroll_line_to_top(
    scroll_handle: &gpui_kit::ScrollHandle,
    line: Bounds<Pixels>,
    window: &mut Window,
) {
    let max_y = scroll_handle.max_offset().y;
    let target_top = scroll_handle.bounds().top() + px(24.0);
    let mut offset = scroll_handle.offset();
    offset.y = (offset.y + (target_top - line.top())).clamp(-max_y, px(0.0));
    scroll_handle.set_offset(offset);
    window.refresh();
}

/// The narrowest a frame shrinks to fit a tall image, so that it stays easy to see and click.
const LOCAL_IMAGE_MIN_WIDTH: f32 = 48.0;

/// The box a local image is drawn in. Its height follows from `aspect`, so it hugs the image at
/// every pane width.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LocalImageFrame {
    max_width: f32,
    aspect: f32,
}

/// Sizes a local image's frame from its HTML size hints, then its natural size. `max_height`
/// applies unless the height is explicit. `None` when the image's aspect ratio is unknown.
fn local_image_frame(
    hint_width: Option<u32>,
    hint_height: Option<u32>,
    natural_size: Option<(u32, u32)>,
    max_height: f32,
) -> Option<LocalImageFrame> {
    let (width, height) = hint_width
        .zip(hint_height)
        .or(natural_size)
        .filter(|(width, height)| *width > 0 && *height > 0)?;
    let aspect = width as f32 / height as f32;
    if let Some(height) = hint_height {
        return Some(LocalImageFrame {
            max_width: hint_width.map_or(height as f32 * aspect, |width| width as f32),
            aspect,
        });
    }
    let fitting_width = (max_height * aspect).max(LOCAL_IMAGE_MIN_WIDTH);
    let max_width = (hint_width.unwrap_or(width) as f32).min(fitting_width);
    Some(LocalImageFrame {
        max_width,
        aspect: aspect.max(max_width / max_height),
    })
}

/// Whether a remote image renders as a badge chip inline with surrounding prose
/// instead of a full-width block.
fn is_inline_remote_item(url: &str, project_id: Option<u32>) -> bool {
    parse_shields_badge(url).is_some()
        || parse_release_badge(url).is_some()
        || (url::Url::parse(url).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
            && !(project_id.is_some() && is_github_image_url(url)))
}

/// Flattens the prepared preview into the index the virtualized renderer draws.
/// Pure structure — no text views are created — so it is cheap enough to recompute
/// per frame and compare against the previous index before resetting the list.
fn markdown_list_entries(
    prepared: &CachedMarkdownPreview,
    project_id: Option<u32>,
) -> Vec<MarkdownListEntry> {
    let mut entries: Vec<MarkdownListEntry> = Vec::new();
    if !prepared.metadata.is_empty() {
        entries.push(MarkdownListEntry::Metadata);
    }
    let mut idx = 0usize;
    while idx < prepared.items.len() {
        if prepared.items[idx].centered_links.is_some() {
            entries.push(MarkdownListEntry::CenteredLinks { idx });
            idx += 1;
            continue;
        }
        match &prepared.segments[idx] {
            MarkdownSegment::Text(_) => {
                let parts = &prepared.table_parts[idx];
                if parts.is_empty() {
                    entries.push(MarkdownListEntry::Text { idx });
                } else {
                    for part_ix in 0..parts.len() {
                        entries.push(MarkdownListEntry::TablePart { idx, part_ix });
                    }
                }
                idx += 1;
            }
            MarkdownSegment::Image { url, .. } if is_inline_remote_item(url, project_id) => {
                let start = idx;
                while idx < prepared.items.len()
                    && let MarkdownSegment::Image { url, .. } = &prepared.segments[idx]
                    && is_inline_remote_item(url, project_id)
                {
                    idx += 1;
                }
                entries.push(MarkdownListEntry::InlineRemoteRow { start, end: idx });
            }
            MarkdownSegment::Image { .. } => {
                entries.push(MarkdownListEntry::Image { idx });
                idx += 1;
            }
            MarkdownSegment::Mermaid { .. } => {
                entries.push(MarkdownListEntry::Mermaid { idx });
                idx += 1;
            }
        }
    }
    entries
}

/// Renders one preview image, reading the active tab's image cache through the workbench
/// because `render_local_markdown_image` owns that lookup.
fn render_preview_image(
    workbench: &WeakEntity<CodeWorkbenchView>,
    cx: &mut App,
    segment_id: MarkdownSegmentId,
    (alt, url): (&str, &str),
    hints: &MarkdownImageHints,
) -> AnyElement {
    let view = workbench.clone();
    workbench
        .update(cx, |this, cx| {
            let Some(tab) = this.active_tab() else {
                return div().into_any_element();
            };
            this.render_local_markdown_image(tab, segment_id, (alt, url), hints, &view, cx)
        })
        .unwrap_or_else(|_| div().into_any_element())
}

/// Renders one Mermaid diagram, reading the active tab's diagram cache through the workbench.
fn render_preview_mermaid(
    workbench: &WeakEntity<CodeWorkbenchView>,
    cx: &mut App,
    segment_id: MarkdownSegmentId,
    source: &str,
) -> AnyElement {
    workbench
        .update(cx, |this, cx| {
            let Some(tab) = this.active_tab() else {
                return div().into_any_element();
            };
            CodeWorkbenchView::render_local_mermaid_diagram(tab, segment_id, source, workbench, cx)
        })
        .unwrap_or_else(|_| div().into_any_element())
}

/// The Markdown preview's scroll surface, isolated into its own `Render` entity so a scroll
/// wheel `notify` repaints only the preview instead of rebuilding the whole `CodeWorkbenchView`
/// (tab bar, file tree, toolbar, split pane).
struct MarkdownPreviewSurface {
    workbench: WeakEntity<CodeWorkbenchView>,
    tab_path: String,
    prepared: Rc<CachedMarkdownPreview>,
    scroll_handle: gpui_kit::ScrollHandle,
    smooth_scroll: Rc<RefCell<SmoothScrollAnimator>>,
    middle_scroll: Option<MiddleScrollState>,
    copied_code_block: Option<u64>,
    hovered_link: Option<SharedString>,
    is_dark: bool,
    markdown_tables: preferences::MarkdownTablesOption,
    project_id: Option<u32>,
    markdown_views: Rc<RefCell<MarkdownViewCache>>,
    list_state: ListState,
    entries: Rc<RefCell<Vec<MarkdownListEntry>>>,
}

impl MarkdownPreviewSurface {
    fn set_hovered_link(&mut self, next: Option<SharedString>, cx: &mut Context<Self>) {
        if self.hovered_link != next {
            self.hovered_link = next;
            cx.notify();
        }
    }
}

impl Render for MarkdownPreviewSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Middle-click autoscroll steps the virtualized list directly; the
        // scroll handle no longer drives the preview surface.
        if let Some(ms) = self.middle_scroll.as_mut() {
            let dt_secs = middle_scroll_dt(ms, Instant::now());
            let (_, vy) = middle_scroll_delta_for_dt(*ms, dt_secs, false, true);
            if vy != 0.0 {
                self.list_state.scroll_by(px(vy));
                window.request_animation_frame();
            } else {
                // Inside the deadzone the tick carried no motion: forget it, so pausing there
                // and then moving out never charges the pause's elapsed time as one frame.
                ms.last_tick = None;
            }
        }
        let view = self.workbench.clone();
        let scroll_handle = self.scroll_handle.clone();
        let prepared = Rc::clone(&self.prepared);

        // The flat block index drives `ListState`; measured item heights and the
        // scroll offset are only cleared when the index itself changes, so scroll
        // frames and tab switches never reset the list.
        let entries = markdown_list_entries(&prepared, self.project_id);
        if entries != *self.entries.borrow() {
            *self.entries.borrow_mut() = entries.clone();
            self.list_state.reset(entries.len());
        }
        let total_entries = entries.len();

        let md_style = obsidian_markdown_text_view_style(self.markdown_tables, cx);
        let inline_code_style = obsidian_inline_code_style(cx);
        let blockquote_style = obsidian_blockquote_style(cx);
        let list_style = obsidian_list_style(cx);
        let extensions = obsidian_markdown_extensions();
        let markdown_views = Rc::clone(&self.markdown_views);
        let tab_path = self.tab_path.clone();
        let copied_code_block = self.copied_code_block;
        let reveal_scroll = scroll_handle.clone();
        let surface_weak = cx.weak_entity();
        let hovered_link = self.hovered_link.clone();

        let list_view = view.clone();
        let list_tab_path = tab_path.clone();
        let markdown_list = list(self.list_state.clone(), move |ix, window, cx| {
            let palette = OxideTheme::read(cx).palette;
            let Some(entry) = entries.get(ix).copied() else {
                return div().into_any_element();
            };
            let make_text_view = |state: &Entity<TextViewState>| {
                let view_for_copy = list_view.clone();
                let view_for_link = list_view.clone();
                let reveal_scroll = reveal_scroll.clone();
                let surface_for_hover = surface_weak.clone();
                let path_for_hover = list_tab_path.clone();
                TextView::new(state)
                    .style(md_style.clone())
                    .inline_code_style(inline_code_style.clone())
                    .blockquote_style(blockquote_style.clone())
                    .list_style(list_style.clone())
                    .markdown_extensions(extensions.clone())
                    .code_block_actions(move |block, _, cx| {
                        use std::hash::{Hash as _, Hasher as _};
                        let palette = OxideTheme::read(cx).palette;
                        let code = block.code();
                        let lang = block.lang();
                        let mut hasher = std::collections::hash_map::DefaultHasher::new();
                        code.hash(&mut hasher);
                        let code_hash = hasher.finish();
                        let is_copied = copied_code_block == Some(code_hash);
                        let view_for_copy = view_for_copy.clone();
                        h_flex()
                            .items_center()
                            .gap_1()
                            .when_some(lang, |row, lang| {
                                row.child(
                                    div().text_xs().text_color(palette.text_muted).child(lang),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!(
                                    "md-copy-code-{code_hash:016x}"
                                )))
                                .ghost()
                                .xsmall()
                                .icon(if is_copied {
                                    Icon::new(IconName::Check).text_color(palette.success)
                                } else {
                                    Icon::new(IconName::Copy)
                                })
                                .tooltip(if is_copied { "Copied" } else { "Copy code" })
                                .on_click(move |_, _, cx| {
                                    let _updated = view_for_copy.update(cx, |this, cx| {
                                        this.copy_markdown_code_block(
                                            code_hash,
                                            code.to_string(),
                                            cx,
                                        );
                                    });
                                }),
                            )
                    })
                    .selectable(true)
                    .w_full()
                    .on_reveal(move |line, window, _| {
                        scroll_line_to_top(&reveal_scroll, line, window);
                    })
                    .on_link_click(move |url, _, window, cx| {
                        let _updated = view_for_link.update(cx, |this, cx| {
                            this.open_markdown_link(url.as_ref(), window, cx);
                        });
                    })
                    .on_link_hover(move |url, _, cx| {
                        let next = url.map(|href| {
                            format_hovered_markdown_link(&path_for_hover, href.as_ref())
                        });
                        let _updated = surface_for_hover.update(cx, |surface, cx| {
                            surface.set_hovered_link(next, cx);
                        });
                    })
            };
            let content: AnyElement = match entry {
                MarkdownListEntry::Metadata => {
                    let theme = cx.theme();
                    let label = prepared
                        .metadata
                        .iter()
                        .map(|(key, value)| format!("{key}: {value}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let entry_count = prepared.metadata.len();
                    v_flex()
                        .id("markdown-frontmatter")
                        .test_support()
                        .aria_label(label)
                        .w_full()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.surface)
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .w_full()
                                .px_3()
                                .py_1p5()
                                .gap_1p5()
                                .items_center()
                                .border_b_1()
                                .border_color(palette.border)
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text_muted)
                                .child(
                                    Icon::new(LucideIcon::Tag)
                                        .xsmall()
                                        .text_color(palette.text_muted),
                                )
                                .child("Properties"),
                        )
                        .children(prepared.metadata.iter().enumerate().map(
                            |(row_ix, (key, value))| {
                                h_flex()
                                    .w_full()
                                    .px_3()
                                    .py_1p5()
                                    .gap_3()
                                    .items_start()
                                    .text_xs()
                                    .when(row_ix + 1 < entry_count, |row| {
                                        row.border_b_1()
                                            .border_color(palette.tint(palette.border, 0.55))
                                    })
                                    .child(
                                        div()
                                            .w(rems(9.5))
                                            .flex_shrink_0()
                                            .truncate()
                                            .font_medium()
                                            .text_color(palette.text_muted)
                                            .child(key.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(palette.text)
                                            .child(value.clone()),
                                    )
                            },
                        ))
                        .into_any_element()
                }
                MarkdownListEntry::CenteredLinks { idx } => {
                    let Some((links, separator)) = &prepared.items[idx].centered_links else {
                        return div().into_any_element();
                    };
                    let segment_id = prepared.segment_ids[idx];
                    let mut row_children: Vec<AnyElement> = Vec::with_capacity(links.len() * 2);
                    for (link_ix, link) in links.iter().enumerate() {
                        if link_ix > 0 {
                            row_children.push(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(palette.text_muted)
                                    .child(separator.clone())
                                    .into_any_element(),
                            );
                        }
                        let view = list_view.clone();
                        let href = link.href.clone();
                        let surface_for_hover = surface_weak.clone();
                        let display_target = format_hovered_markdown_link(&list_tab_path, &href);
                        row_children.push(
                            div()
                                .id(SharedString::from(format!(
                                    "markdown-nav-link:{}:{link_ix}",
                                    segment_id.key()
                                )))
                                .test_support()
                                .aria_label(link.label.clone())
                                .cursor_pointer()
                                .text_size(px(14.0))
                                .text_color(palette.text_accent)
                                .underline()
                                .hover(|s| s.text_color(palette.accent_hover))
                                .on_hover(move |hovered, _, cx| {
                                    let next = (*hovered).then(|| display_target.clone());
                                    let _updated = surface_for_hover.update(cx, |surface, cx| {
                                        surface.set_hovered_link(next, cx);
                                    });
                                })
                                .on_click(move |_, window, cx| {
                                    let _updated = view.update(cx, |this, cx| {
                                        this.open_markdown_link(&href, window, cx);
                                    });
                                })
                                .child(link.label.clone())
                                .into_any_element(),
                        );
                    }
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .justify_center()
                        .items_center()
                        .gap_1p5()
                        .py_1()
                        .children(row_children)
                        .into_any_element()
                }
                MarkdownListEntry::Text { idx } => {
                    let MarkdownSegment::Text(markdown) = &prepared.segments[idx] else {
                        return div().into_any_element();
                    };
                    let key = SharedString::from(format!(
                        "code-markdown-preview:{}:{}",
                        tab_path,
                        prepared.segment_ids[idx].key()
                    ));
                    let state = markdown_views.borrow_mut().get_or_create(key, markdown, cx);
                    // An anchor link asks where its heading was painted.
                    state.update(cx, |state, cx| state.set_hit_testable(true, cx));
                    let tv = make_text_view(&state);
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(MARKDOWN_BODY_FONT_SIZE))
                        .line_height(relative(1.65))
                        .text_color(palette.text)
                        .child(tv)
                        .into_any_element()
                }
                MarkdownListEntry::TablePart { idx, part_ix } => {
                    let Some((is_table, part_markdown)) = prepared.table_parts[idx].get(part_ix)
                    else {
                        return div().into_any_element();
                    };
                    let key = SharedString::from(format!(
                        "code-markdown-preview:{}:{}",
                        tab_path,
                        prepared.segment_ids[idx].key()
                    ));
                    let part_key = SharedString::from(format!("{key}:{part_ix}"));
                    let state = markdown_views.borrow_mut().get_or_create(
                        part_key.clone(),
                        part_markdown,
                        cx,
                    );
                    // An anchor link asks where its heading was painted.
                    state.update(cx, |state, cx| state.set_hit_testable(true, cx));
                    let tv = make_text_view(&state);
                    if *is_table {
                        let scroll_state = window.use_keyed_state(
                            SharedString::from(format!("md-table-scroll:{part_key}")),
                            cx,
                            |_, _| {
                                (
                                    gpui_kit::ScrollHandle::new(),
                                    Rc::new(Cell::new(None::<(Pixels, Pixels)>)),
                                )
                            },
                        );
                        let (table_scroll, drag_state) = scroll_state.read(cx).clone();
                        let drag_down = drag_state.clone();
                        let scroll_down = table_scroll.clone();
                        let drag_move = drag_state.clone();
                        let scroll_move = table_scroll.clone();
                        let drag_up = drag_state.clone();
                        let drag_up_out = drag_state;
                        let wrap_id =
                            SharedString::from(format!("md-table-scroll-wrap:{part_key}"));
                        // An explicit horizontal scroll area instead of
                        // `overflow_x_scrollbar`: that wrapper keys its
                        // scroll handle off its call site, so every
                        // table in a document shares one scroll
                        // position, and its overlay scrollbar follows
                        // the platform scrollbar mode. Here the handle
                        // is per-table and the bar is
                        // `ScrollbarMode::Hover`: it stays out of the
                        // way at rest and appears when the pointer
                        // reaches its track, where it can be dragged.
                        // The layout mirrors `Scrollable`'s horizontal
                        // axis: a clipping root, a scroll area sized to
                        // it, and content sized by its own table.
                        div()
                            .id(wrap_id)
                            .test_support()
                            .size_full()
                            .min_w_0()
                            // The root declares the scrolled axis
                            // clipped, so as a flex item of the
                            // reading column it shrinks to the
                            // column instead of pushing siblings
                            // out.
                            .overflow_x_hidden()
                            .relative()
                            .flex()
                            .flex_row()
                            // Capture phase, so a middle press over a
                            // table cell reaches this wrapper before the
                            // selectable text view beneath it takes the
                            // press, and the page-level pan never sees it.
                            .capture_any_mouse_down(move |ev: &MouseDownEvent, _, cx| {
                                if ev.button != MouseButton::Middle {
                                    return;
                                }
                                drag_down.set(Some((ev.position.x, scroll_down.offset().x)));
                                cx.stop_propagation();
                            })
                            .on_mouse_move(move |ev: &MouseMoveEvent, window, _| {
                                let Some((start_x, start_offset_x)) = drag_move.get() else {
                                    return;
                                };
                                if ev.pressed_button != Some(MouseButton::Middle) {
                                    drag_move.set(None);
                                    return;
                                }
                                let max_x = scroll_move.max_offset().x;
                                let next_x = (start_offset_x + (ev.position.x - start_x))
                                    .clamp(-max_x, px(0.0));
                                scroll_move.set_offset(point(next_x, scroll_move.offset().y));
                                window.refresh();
                            })
                            .on_mouse_up(MouseButton::Middle, move |_, _, _| {
                                drag_up.set(None);
                            })
                            .on_mouse_up_out(MouseButton::Middle, move |_, _, _| {
                                drag_up_out.set(None);
                            })
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "md-table-scroll-area:{part_key}"
                                    )))
                                    .size_full()
                                    .flex()
                                    .flex_row()
                                    .overflow_x_scroll()
                                    .track_scroll(&table_scroll)
                                    // On a single-axis area gpui
                                    // remaps the other axis' gesture
                                    // deltas onto it, which would
                                    // scroll this area vertically.
                                    .lock_scroll_axis()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "md-table-scroll-content:{part_key}"
                                            )))
                                            .flex_none()
                                            .w_auto()
                                            .min_w_full()
                                            .text_size(px(MARKDOWN_BODY_FONT_SIZE))
                                            .line_height(relative(1.65))
                                            .text_color(palette.text)
                                            .child(tv),
                                    ),
                            )
                            .child(
                                div().absolute().inset_0().child(
                                    Scrollbar::horizontal(&table_scroll)
                                        .mode(ScrollbarMode::Hover)
                                        .viewport_from_layout(),
                                ),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(MARKDOWN_BODY_FONT_SIZE))
                            .line_height(relative(1.65))
                            .text_color(palette.text)
                            .child(tv)
                            .into_any_element()
                    }
                }
                MarkdownListEntry::InlineRemoteRow { start, end } => {
                    let mut chips = Vec::new();
                    let mut any_centered = false;
                    for row_ix in start..end {
                        if let MarkdownSegment::Image { alt, url } = &prepared.segments[row_ix] {
                            any_centered |= prepared.items[row_ix].image_hints.centered;
                            chips.push(render_preview_image(
                                &list_view,
                                cx,
                                prepared.segment_ids[row_ix],
                                (alt, url),
                                &prepared.items[row_ix].image_hints,
                            ));
                        }
                    }
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .when(any_centered, |row| row.justify_center())
                        .children(chips)
                        .into_any_element()
                }
                MarkdownListEntry::Image { idx } => {
                    let MarkdownSegment::Image { alt, url } = &prepared.segments[idx] else {
                        return div().into_any_element();
                    };
                    render_preview_image(
                        &list_view,
                        cx,
                        prepared.segment_ids[idx],
                        (alt, url),
                        &prepared.items[idx].image_hints,
                    )
                }
                MarkdownListEntry::Mermaid { idx } => {
                    let MarkdownSegment::Mermaid { source } = &prepared.segments[idx] else {
                        return div().into_any_element();
                    };
                    render_preview_mermaid(&list_view, cx, prepared.segment_ids[idx], source)
                }
            };

            let column = div()
                .w_full()
                .max_w(rems(48.0))
                .min_w_0()
                .px_6()
                .when(ix == 0, |el| el.pt_7())
                .when(ix + 1 < total_entries, |el| el.pb_3())
                .when(ix + 1 == total_entries, |el| el.pb_7());
            let column_el: AnyElement = if ix == 0 {
                column
                    .id("markdown-reading-column")
                    .test_support()
                    .child(content)
                    .into_any_element()
            } else {
                column.child(content).into_any_element()
            };
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(column_el)
                .into_any_element()
        });

        let view_down = view.clone();
        let view_left = view.clone();
        let view_right = view.clone();
        let view_move = view.clone();
        let view_up = view.clone();
        let view_up_out = view;
        let scroll_anim = self.smooth_scroll.clone();
        let viewport_bounds = scroll_handle.bounds();

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .id("markdown-scroll-area")
                    .size_full()
                    .overflow_hidden()
                    .track_scroll(&scroll_handle)
                    .on_scroll(move |_, _, _| {
                        cancel_smooth_scroll(&scroll_anim);
                    })
                    .on_mouse_down(
                        MouseButton::Middle,
                        move |ev: &MouseDownEvent, window, cx| {
                            let _res = view_down.update(cx, |this, cx| {
                                this.focus_handle.focus(window, cx);
                                if let Some(tab) = this.active_tab_mut() {
                                    cancel_smooth_scroll(&tab.preview_state.markdown_smooth_scroll);
                                    CodeWorkbenchView::toggle_middle_scroll_slot(
                                        &mut tab.preview_state.markdown_middle_scroll,
                                        ev.position,
                                    );
                                    cx.notify();
                                }
                            });
                            cx.stop_propagation();
                        },
                    )
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let _res = view_left.update(cx, |this, cx| {
                            this.focus_handle.focus(window, cx);
                            if let Some(tab) = this.active_tab_mut()
                                && tab.preview_state.markdown_middle_scroll.take().is_some()
                            {
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                        let _res = view_right.update(cx, |this, cx| {
                            this.focus_handle.focus(window, cx);
                            if let Some(tab) = this.active_tab_mut()
                                && tab.preview_state.markdown_middle_scroll.take().is_some()
                            {
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_move(move |ev: &MouseMoveEvent, _, cx| {
                        let _res = view_move.update(cx, |this, cx| {
                            if let Some(tab) = this.active_tab_mut()
                                && CodeWorkbenchView::update_middle_scroll_slot(
                                    &mut tab.preview_state.markdown_middle_scroll,
                                    ev.position,
                                    ev.pressed_button == Some(MouseButton::Middle),
                                )
                            {
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up(MouseButton::Middle, move |_, _, cx| {
                        let _res = view_up.update(cx, |this, cx| {
                            if let Some(tab) = this.active_tab_mut()
                                && CodeWorkbenchView::finish_middle_scroll_slot(
                                    &mut tab.preview_state.markdown_middle_scroll,
                                )
                            {
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up_out(MouseButton::Middle, move |_, _, cx| {
                        let _res = view_up_out.update(cx, |this, cx| {
                            if let Some(tab) = this.active_tab_mut()
                                && CodeWorkbenchView::finish_middle_scroll_slot(
                                    &mut tab.preview_state.markdown_middle_scroll,
                                )
                            {
                                cx.notify();
                            }
                        });
                    })
                    .child(markdown_list.size_full()),
            )
            .child(Scrollbar::vertical(&self.list_state))
            .when_some(hovered_link, |el, target| {
                let palette = OxideTheme::read(cx).palette;
                let theme = cx.theme();
                el.child(
                    div()
                        .id("markdown-link-hover-preview")
                        .test_support()
                        .aria_label(target.clone())
                        .absolute()
                        .bottom_2()
                        .left_2()
                        .max_w(rems(36.0))
                        .px_2()
                        .py_1()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.surface)
                        .text_xs()
                        .text_color(palette.text_muted)
                        .truncate()
                        .child(target),
                )
            })
            .when_some(
                self.middle_scroll
                    .filter(|_| f32::from(viewport_bounds.size.width) > 1.0),
                |el, ms| {
                    el.child(render_middle_scroll_indicator(
                        ms,
                        viewport_bounds,
                        false,
                        true,
                        cx,
                    ))
                },
            )
    }
}

/// `MiddleScrollState` is not `PartialEq`; compare its fields so the workbench can tell whether
/// a middle-click autoscroll actually changed before re-rendering the surface.
fn middle_scroll_changed(a: Option<MiddleScrollState>, b: Option<MiddleScrollState>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(x), Some(y)) => {
            x.origin.x != y.origin.x
                || x.origin.y != y.origin.y
                || x.cursor.x != y.cursor.x
                || x.cursor.y != y.cursor.y
                || x.moved_while_held != y.moved_while_held
                || x.locked != y.locked
        }
        _ => true,
    }
}

impl CodeWorkbenchView {
    pub(super) fn copy_markdown_code_block(
        &mut self,
        code_hash: u64,
        code: String,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.copied_code_block = Some(code_hash);
        cx.notify();
        self._copied_code_block_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _updated = weak.update(cx, |this, cx| {
                if this.copied_code_block == Some(code_hash) {
                    this.copied_code_block = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn render_active_dual_mode_split(
        &mut self,
        view: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let min_pane_width = rems(15.).to_pixels(window.rem_size());
        let kind = {
            let tab = self.active_tab()?;
            let PreviewCapability::DualMode(kind) = tab.preview_capability else {
                return None;
            };
            kind
        };
        let preview = self.render_active_dual_mode_preview(view, window, cx)?;
        let tab = self.active_tab()?;
        let editor = self.render_editor(tab, view, cx);
        let palette = OxideTheme::read(cx).palette;
        let prefix = kind.element_prefix();
        let split_id = format!("{prefix}-split");
        let code_pane_id = format!("{prefix}-code-pane");
        let preview_pane_id = format!("{prefix}-preview-pane");
        let handle_id = format!("{prefix}-split-handle");
        let bounds_cell = Rc::clone(&self.preview_split_bounds);
        let stored_bounds = bounds_cell.get();
        let total_w = f32::from(stored_bounds.size.width);
        let min_w = f32::from(min_pane_width).min((total_w * 0.45).max(1.0));
        let custom_code_w = self.preview_split_ratio.and_then(|ratio| {
            (total_w > 1.0)
                .then(|| px((total_w * ratio).clamp(min_w, (total_w - min_w).max(min_w))))
        });
        let view_reset = view.clone();
        let make_apply_split = |view: WeakEntity<Self>, bounds_cell: Rc<Cell<Bounds<Pixels>>>| {
            move |position: Point<Pixels>, window: &mut Window, cx: &mut App| {
                let bounds = bounds_cell.get();
                let width = f32::from(bounds.size.width);
                if width <= 1.0 {
                    return;
                }
                let min_pane = f32::from(rems(15.0).to_pixels(window.rem_size())).min(width * 0.45);
                let local_x = f32::from(position.x - bounds.origin.x);
                let clamped_x = local_x.clamp(min_pane, (width - min_pane).max(min_pane));
                let _updated = view.update(cx, |this, cx| {
                    this.preview_split_ratio = Some((clamped_x / width).clamp(0.1, 0.9));
                    cx.notify();
                });
            }
        };
        let apply_drag = make_apply_split(view.clone(), Rc::clone(&self.preview_split_bounds));
        let apply_start = make_apply_split(view.clone(), Rc::clone(&self.preview_split_bounds));
        Some(
            h_flex()
                .id(split_id)
                .test_support()
                .relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .on_drag_move::<DragPreviewSplit>(
                    move |ev: &DragMoveEvent<DragPreviewSplit>, window, cx| {
                        apply_drag(ev.event.position, window, cx);
                    },
                )
                .child(
                    canvas(
                        move |bounds, _, _| {
                            bounds_cell.set(bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(
                    v_flex()
                        .id(code_pane_id)
                        .test_support()
                        .h_full()
                        .min_w_0()
                        .min_h_0()
                        .when_some(custom_code_w, |el, w| el.w(w).flex_shrink_0())
                        .when(custom_code_w.is_none(), |el| el.flex_1())
                        .when(tab.truncated, |pane| {
                            pane.child(
                                h_flex()
                                    .w_full()
                                    .flex_none()
                                    .px_3()
                                    .py_1()
                                    .gap_2()
                                    .items_center()
                                    .border_b_1()
                                    .border_color(palette.tint(palette.warning, 0.30))
                                    .bg(palette.tint(palette.warning, 0.12))
                                    .text_xs()
                                    .text_color(palette.text)
                                    .child(
                                        Icon::new(IconName::TriangleAlert)
                                            .xsmall()
                                            .text_color(palette.warning),
                                    )
                                    .child("File truncated at 1 MiB (read-only)."),
                            )
                        })
                        .child(editor),
                )
                .child(
                    v_flex()
                        .id(preview_pane_id)
                        .test_support()
                        .track_focus(&self.split_preview_focus)
                        .when(
                            oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                && self.split_preview_focus.is_focused(window),
                            |el| el.focus_ring_style(window, cx),
                        )
                        .relative()
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .min_h_0()
                        .child(preview)
                        .child(
                            resize_handle(SharedString::from(handle_id), Axis::Horizontal)
                                .on_drag(DragPreviewSplit, move |drag, _, window, cx| {
                                    apply_start(window.mouse_position(), window, cx);
                                    cx.new(|_| drag.clone())
                                })
                                .on_double_click(move |_, _, cx| {
                                    let _updated = view_reset.update(cx, |this, cx| {
                                        this.preview_split_ratio = None;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_active_dual_mode_preview(
        &mut self,
        view: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let tab = self.active_tab_mut()?;
        if tab.preview_capability.delimited_kind().is_some() {
            crate::preview_render::render_delimited_preview(
                &mut tab.preview_state,
                view,
                window,
                cx,
            )
        } else if tab.preview_capability.is_svg() {
            Some(crate::preview_render::render_svg_preview(
                &tab.preview_state,
                cx,
            ))
        } else if tab.preview_capability.is_mermaid() {
            Some(crate::preview_render::render_mermaid_preview(
                &tab.preview_state,
                cx,
            ))
        } else {
            self.render_active_markdown_preview(view, window, cx)
        }
    }

    fn render_active_markdown_preview(
        &self,
        view: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        if !tab.preview_capability.is_markdown() {
            return None;
        }
        let palette = OxideTheme::read(cx).palette;
        let scroll_handle = tab.preview_state.markdown_scroll_handle.clone();
        let middle_scroll = tab.preview_state.markdown_middle_scroll;
        let source = &tab.preview_state.content;
        let source_hash = {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            source.hash(&mut hasher);
            hasher.finish()
        };
        let is_dark = palette.is_dark;
        let tables_mode = self.settings.markdown_tables;
        let prepared_state = window.use_keyed_state(
            SharedString::from(format!("md-preview-prepared:{}", tab.path)),
            cx,
            |_, _| {
                Rc::new(CachedMarkdownPreview::build(
                    source,
                    source_hash,
                    is_dark,
                    tables_mode,
                ))
            },
        );
        let prepared = {
            let needs_rebuild =
                !prepared_state
                    .read(cx)
                    .matches(source, source_hash, is_dark, tables_mode);
            if needs_rebuild {
                let rebuilt = Rc::new(CachedMarkdownPreview::build(
                    source,
                    source_hash,
                    is_dark,
                    tables_mode,
                ));
                prepared_state.update(cx, |slot, _| {
                    *slot = Rc::clone(&rebuilt);
                });
                rebuilt
            } else {
                Rc::clone(prepared_state.read(cx))
            }
        };

        let surface = window.use_keyed_state(
            SharedString::from(format!("md-preview-surface:{}", tab.path)),
            cx,
            |_, _| MarkdownPreviewSurface {
                workbench: view.clone(),
                tab_path: tab.path.clone(),
                prepared: Rc::clone(&prepared),
                scroll_handle: scroll_handle.clone(),
                smooth_scroll: Rc::clone(&tab.preview_state.markdown_smooth_scroll),
                middle_scroll,
                copied_code_block: self.copied_code_block,
                hovered_link: None,
                is_dark,
                markdown_tables: tables_mode,
                project_id: self.project_id,
                markdown_views: Rc::clone(&self.markdown_views),
                list_state: tab.preview_state.markdown_list_state.clone(),
                entries: Rc::clone(&tab.preview_state.markdown_list_entries),
            },
        );
        let changed = {
            let current = surface.read(cx);
            !Rc::ptr_eq(&current.prepared, &prepared)
                || current.copied_code_block != self.copied_code_block
                || middle_scroll_changed(current.middle_scroll, middle_scroll)
                || current.is_dark != is_dark
                || current.markdown_tables != tables_mode
        };
        if changed {
            surface.update(cx, |surface, surface_cx| {
                surface.prepared = Rc::clone(&prepared);
                surface.copied_code_block = self.copied_code_block;
                // Keep the surface's tick so cursor updates do not reset the autoscroll dt.
                let mut next_middle_scroll = middle_scroll;
                if let (Some(next), Some(current)) =
                    (&mut next_middle_scroll, surface.middle_scroll)
                {
                    next.last_tick = current.last_tick;
                }
                surface.middle_scroll = next_middle_scroll;
                surface.is_dark = is_dark;
                surface.markdown_tables = tables_mode;
                surface_cx.notify();
            });
        }

        Some(
            v_flex()
                .id("markdown-preview")
                .test_support()
                .size_full()
                .min_w_0()
                .min_h_0()
                .bg(palette.background)
                .text_color(palette.text)
                .child(surface.clone())
                .into_any_element(),
        )
    }

    fn render_local_mermaid_diagram(
        tab: &EditorTab,
        segment_id: MarkdownSegmentId,
        source: &str,
        view: &WeakEntity<Self>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let segment_key = segment_id.key();
        match tab.preview_state.mermaid_diagrams.get(&segment_id) {
            Some(LocalMermaidDiagram::Loaded {
                rendered,
                image,
                inline,
                ..
            }) => {
                let image_for_click = std::sync::Arc::clone(image);
                let natural_size = rendered.natural_size;
                let origin = ImageOrigin::default();
                let probe = origin.probe(format!("markdown-mermaid-origin:{segment_key}"));
                let drawn = inline.image.as_ref().unwrap_or(image);
                let content = img(ImageSource::Render(std::sync::Arc::clone(drawn)));
                let content = match natural_size {
                    Some((width, height)) if width > 0 && height > 0 => {
                        let path = tab.path.clone();
                        let view = view.clone();
                        let requested = inline.requested;
                        div()
                            .w_full()
                            .aspect_ratio(width as f32 / height as f32)
                            .child(content.size_full())
                            .on_prepaint(move |bounds, window, cx| {
                                let size = bounds.size.map(|length| {
                                    let pixels = f32::from(length) * window.scale_factor();
                                    DevicePixels((pixels.round() as i32).max(1))
                                });
                                if requested == Some(size) {
                                    return;
                                }
                                cx.defer(move |cx| {
                                    let _updated = view.update(cx, |this, cx| {
                                        this.request_mermaid_raster(&path, segment_id, size, cx);
                                    });
                                });
                            })
                            .into_any_element()
                    }
                    _ => content.w_full().into_any_element(),
                };
                let button = viewer_button(
                    format!("markdown-mermaid:{segment_key}"),
                    if palette.is_dark {
                        "Mermaid diagram · Dark theme"
                    } else {
                        "Mermaid diagram · Light theme"
                    },
                    cx,
                )
                .w_full()
                .when_some(rendered.inline_width(), |button, width| {
                    button.max_w(px(width))
                })
                .on_click(move |_, window, cx| {
                    ImageLightbox::new(std::sync::Arc::clone(&image_for_click), natural_size)
                        .caption("Mermaid diagram")
                        .origin(origin.clone())
                        .open(window, cx);
                })
                .child(content)
                .child(probe);
                h_flex()
                    .w_full()
                    .justify_center()
                    .child(button)
                    .into_any_element()
            }
            Some(LocalMermaidDiagram::Failed { error, .. }) => v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .id(format!("markdown-mermaid-error:{segment_key}"))
                        .test_support()
                        .aria_label(format!("Mermaid preview unavailable. {error}"))
                        .w_full()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .rounded_r(theme.radius)
                        .border_l(px(3.0))
                        .border_color(palette.warning)
                        .bg(palette.tint(palette.warning, 0.10))
                        .text_xs()
                        .text_color(palette.text)
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .xsmall()
                                .text_color(palette.warning),
                        )
                        .child(format!("Couldn’t render the Mermaid diagram. {error}")),
                )
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .id(format!("markdown-mermaid-source:{segment_key}"))
                        .test_support()
                        .aria_label(format!("Mermaid source\n{source}"))
                        .w_full()
                        .px_3()
                        .py_2p5()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.surface)
                        .text_xs()
                        .text_color(palette.text)
                        .child(source.to_string()),
                )
                .into_any_element(),
            _ => div()
                .id(format!("markdown-mermaid-loading:{segment_key}"))
                .test_support()
                .aria_label("Rendering Mermaid diagram…")
                .w_full()
                .px_3()
                .py_2p5()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(palette.border)
                .bg(palette.surface)
                .text_xs()
                .text_color(palette.text_muted)
                .child("Rendering Mermaid diagram…")
                .into_any_element(),
        }
    }

    fn render_markdown_image_status(
        id: String,
        label: String,
        status: String,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        h_flex()
            .id(SharedString::from(id))
            .test_support()
            .aria_label(format!("{label}. {status}"))
            .w_full()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .child(
                Icon::new(LucideIcon::EyeOff)
                    .xsmall()
                    .text_color(palette.text_muted),
            )
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(palette.text)
                    .child(label),
            )
            .child(div().text_xs().text_color(palette.text_muted).child(status))
            .into_any_element()
    }

    fn render_local_markdown_image(
        &self,
        tab: &EditorTab,
        segment_id: MarkdownSegmentId,
        (alt, url): (&str, &str),
        hints: &MarkdownImageHints,
        view: &WeakEntity<Self>,
        cx: &mut App,
    ) -> AnyElement {
        let occurrence = segment_id.occurrence();
        let label = if alt.trim().is_empty() {
            url.to_string()
        } else {
            alt.to_string()
        };
        let badge = parse_shields_badge(url)
            .map(|badge| (badge, alt.to_string()))
            .or_else(|| {
                let release = parse_release_badge(url)?;
                let badge = release.with_tag(&ReleaseTags::known(&release.repo, cx));
                // The alt text cannot know the version, so a screen reader hears both.
                let name = match alt.trim() {
                    "" => String::new(),
                    alt => format!("{alt}: {}", badge.message),
                };
                Some((badge, name))
            });
        if let Some((badge, name)) = badge {
            let on_click = hints.link_href.clone().map(|href| {
                let view = view.clone();
                Box::new(
                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                        let _updated = view.update(cx, |this, cx| {
                            this.open_markdown_link(&href, window, cx);
                        });
                    },
                )
                    as Box<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static>
            });
            return render_shields_badge(
                SharedString::from(format!("markdown-shields-badge:{url}:{occurrence}")),
                &name,
                &badge,
                on_click,
            );
        }
        if url::Url::parse(url).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https")) {
            let base_id = ElementId::from(format!("markdown-remote-image:{url}"));
            return render_markdown_image(
                &base_id,
                occurrence,
                alt,
                url,
                &MarkdownImageContext::local(
                    self.project_id,
                    Rc::clone(&self.on_open_external_link),
                ),
                cx,
            );
        }

        let path = normalize_markdown_image(&tab.path, url);
        let entry = path
            .as_ref()
            .and_then(|path| tab.preview_state.markdown_images.get(path));
        match entry {
            Some(LocalMarkdownImage::Loaded {
                image,
                natural_size,
                ..
            }) => {
                let image = std::sync::Arc::clone(image);
                let natural_size = *natural_size;
                let image_for_click = std::sync::Arc::clone(&image);
                let title = label.clone();
                let origin = ImageOrigin::default();
                let probe = origin.probe(format!("markdown-local-image-origin:{url}:{occurrence}"));
                let max_height = f32::from(cx.theme().font_size) * 28.0;
                let hint_width = hints.width.filter(|width| *width > 0);
                let hint_height = hints.height.filter(|height| *height > 0);
                let frame = local_image_frame(hint_width, hint_height, natural_size, max_height);
                let img_el = img(ImageSource::Image(image))
                    .id(format!("markdown-local-image-content:{url}:{occurrence}"))
                    .object_fit(ObjectFit::Contain);
                let image_content = match frame {
                    Some(frame) => div()
                        .w_full()
                        .aspect_ratio(frame.aspect)
                        .child(img_el.size_full())
                        .into_any_element(),
                    None => img_el
                        .max_w_full()
                        .map(|el| match (hint_width, hint_height) {
                            (Some(w), _) => el.w(px(w as f32)).max_h(px(max_height)),
                            (None, Some(h)) => el.h(px(h as f32)),
                            (None, None) => el.w_full().max_h(px(max_height)),
                        })
                        .into_any_element(),
                };

                let button = viewer_button(
                    format!("markdown-local-image:{url}:{occurrence}"),
                    format!("View {label} full size"),
                    cx,
                )
                .map(|btn| match frame {
                    Some(frame) => btn.w_full().max_w(px(frame.max_width)),
                    None => btn.max_w_full(),
                })
                .on_click(move |_, window, cx| {
                    ImageLightbox::new(std::sync::Arc::clone(&image_for_click), natural_size)
                        .caption(title.clone())
                        .origin(origin.clone())
                        .open(window, cx);
                })
                .child(image_content)
                .child(probe);

                h_flex()
                    .w_full()
                    .when(hints.centered, |row| row.justify_center())
                    .child(button)
                    .into_any_element()
            }
            Some(LocalMarkdownImage::Loading(_)) => Self::render_markdown_image_status(
                format!("markdown-local-image-loading:{url}:{occurrence}"),
                label,
                "Loading image…".to_string(),
                cx,
            ),
            Some(LocalMarkdownImage::Failed(error)) => {
                let status = match error {
                    RasterPreviewError::TooLarge { size, limit } => format!(
                        "Image is too large to preview ({}; limit {}).",
                        human_readable_size(*size),
                        human_readable_size(*limit)
                    ),
                    RasterPreviewError::Decode(_) => {
                        "The image is corrupted or cannot be decoded.".to_string()
                    }
                    RasterPreviewError::Read(_) => {
                        "The image is missing or cannot be read safely.".to_string()
                    }
                };
                Self::render_markdown_image_status(
                    format!("markdown-local-image-fallback:{url}:{occurrence}"),
                    label,
                    status,
                    cx,
                )
            }
            None => {
                let status = if path.is_none() {
                    "This image path is outside the current folder or uses an unsupported scheme."
                        .to_string()
                } else {
                    "This image format is not supported.".to_string()
                };
                Self::render_markdown_image_status(
                    format!("markdown-local-image-fallback:{url}:{occurrence}"),
                    label,
                    status,
                    cx,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{VisualTestContext, size};

    use super::*;
    use super::{LocalImageFrame, local_image_frame, split_markdown_tables};

    #[test]
    fn split_markdown_tables_separates_heading_table_and_paragraph() {
        let markdown = "# Heading\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\nParagraph.\n";
        assert_eq!(
            split_markdown_tables(markdown),
            vec![
                (false, "# Heading\n\n".to_string()),
                (true, "| a | b |\n| --- | --- |\n| 1 | 2 |\n".to_string()),
                (false, "\nParagraph.\n".to_string()),
            ]
        );
    }

    #[test]
    fn split_markdown_tables_keeps_table_free_prose_whole() {
        let markdown = "# Heading\n\nA pipe `a | b` in prose, and a rule:\n\n---\n";
        assert_eq!(
            split_markdown_tables(markdown),
            vec![(
                false,
                "# Heading\n\nA pipe `a | b` in prose, and a rule:\n\n---\n".to_string()
            )]
        );
    }

    #[test]
    fn split_markdown_tables_skips_blank_spans_between_tables() {
        let markdown = "| a |\n| - |\n| 1 |\n\n   \n| b |\n| - |\n| 2 |\n";
        assert_eq!(
            split_markdown_tables(markdown),
            vec![
                (true, "| a |\n| - |\n| 1 |\n".to_string()),
                (true, "| b |\n| - |\n| 2 |\n".to_string()),
            ]
        );
    }

    #[test]
    fn format_hovered_markdown_link_shows_resolved_destination() {
        assert_eq!(
            format_hovered_markdown_link("riassunti/attacchi/A3.md", "./A5-dos-ddos-botnet.md")
                .as_ref(),
            "riassunti/attacchi/A5-dos-ddos-botnet.md"
        );
        assert_eq!(
            format_hovered_markdown_link("riassunti/attacchi/A3.md", "../difesa/D1.md").as_ref(),
            "riassunti/difesa/D1.md"
        );
        assert_eq!(
            format_hovered_markdown_link("A3.md", "#ciclo-di-vita").as_ref(),
            "#ciclo-di-vita"
        );
        assert_eq!(
            format_hovered_markdown_link("A3.md", "https://example.com/docs").as_ref(),
            "https://example.com/docs"
        );
        assert_eq!(
            format_hovered_markdown_link("A3.md", "../outside.md").as_ref(),
            "../outside.md"
        );
    }

    #[test]
    fn resolve_markdown_heading_target_finds_headings_across_scroll_mode_tables() {
        let md = "# Intro\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\n## Ciclo di vita\n\nText.\n";
        let items = oxide_ui::widgets::markdown::split_local_markdown_items(md);
        let segments: Vec<_> = items.iter().map(|i| i.segment.clone()).collect();
        let segment_ids = markdown_segment_ids(&segments);
        let (segment_id, source_range, title) =
            find_markdown_heading(&items, &segment_ids, "ciclo-di-vita").expect("heading");
        assert_eq!(title, "Ciclo di vita");

        let (list_ix, key, local_range) = resolve_markdown_heading_target(
            &MarkdownHeadingContext {
                tab_path: "docs/A3.md",
                has_metadata: false,
                items: &items,
                segments: &segments,
                segment_ids: &segment_ids,
                tables_mode: preferences::MarkdownTablesOption::Scroll,
                project_id: None,
            },
            segment_id,
            source_range,
        )
        .expect("resolved heading target");
        assert_eq!(list_ix, 2);
        assert_eq!(
            key.as_ref(),
            format!("code-markdown-preview:docs/A3.md:{}:2", segment_id.key())
        );
        let parts = split_markdown_tables(md);
        assert_eq!(&parts[2].1[local_range], "Ciclo di vita");
    }

    /// A raster with exactly the pixels it covers is sharp on every display.
    #[gpui_kit::test]
    fn mermaid_diagrams_are_rasterized_at_the_size_they_have_in_the_page(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let folder = temp.path().join("project");
        std::fs::create_dir_all(&folder).expect("create folder");
        std::fs::write(
            folder.join("README.md"),
            "```mermaid\nflowchart LR\n  A[Collect the ideas] --> B[Write the spec] --> C[Build the change] --> D[Review the diff]\n```\n",
        )
        .expect("write README");
        let project = core
            .add_project(folder.to_str().expect("utf8 path"))
            .expect("add project");
        cx.update(|cx| {
            crate::test_support::init_app(&core, oxide_ui::storage::UiStorage::in_memory(), cx);
        });
        let window = cx.add_window(|_, cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        });
        let view = window.root(cx).expect("view");
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_file("README.md".to_string(), true, window, cx);
            });
        });
        let mut aspects = Vec::new();
        for pane_width in [500.0, 380.0] {
            cx.simulate_resize(size(px(pane_width), px(600.0)));
            cx.run_until_parked();
            let scale = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.scale_factor()
            });
            cx.run_until_parked();
            let raster = view.read_with(cx, |view, _| {
                let tab = view.active_tab().expect("tab");
                let diagram = tab.preview_state.mermaid_diagrams.values().next();
                let Some(LocalMermaidDiagram::Loaded { inline, .. }) = diagram else {
                    panic!("the diagram is not loaded");
                };
                inline.image.as_ref().expect("raster").size(0)
            });
            // The reading column has 24 pixels of padding on each side.
            assert_eq!(raster.width.0 as f32, (pane_width - 48.0) * scale);
            aspects.push(raster.width.0 as f32 / raster.height.0 as f32);
        }
        assert!((aspects[0] / aspects[1] - 1.0).abs() < 0.02, "{aspects:?}");
    }

    #[test]
    fn local_image_frame_follows_hints_then_natural_size() {
        let frame = |max_width, aspect| Some(LocalImageFrame { max_width, aspect });
        for (case, hint_width, hint_height, natural_size, expected) in [
            ("natural", None, None, Some((240, 120)), frame(240.0, 2.0)),
            ("wide", None, None, Some((1600, 400)), frame(1600.0, 4.0)),
            ("tall", None, None, Some((400, 1600)), frame(100.0, 0.25)),
            ("sliver", None, None, Some((100, 6400)), frame(48.0, 0.12)),
            ("icon", None, None, Some((16, 16)), frame(16.0, 1.0)),
            (
                "width",
                Some(300),
                None,
                Some((1600, 400)),
                frame(300.0, 4.0),
            ),
            (
                "tall width",
                Some(300),
                None,
                Some((400, 1600)),
                frame(100.0, 0.25),
            ),
            (
                "height",
                None,
                Some(800),
                Some((1600, 400)),
                frame(3200.0, 4.0),
            ),
            ("both", Some(600), Some(800), None, frame(600.0, 0.75)),
            ("no ratio", Some(600), None, None, None),
            ("empty", None, None, Some((0, 100)), None),
        ] {
            assert_eq!(
                local_image_frame(hint_width, hint_height, natural_size, 400.0),
                expected,
                "{case}"
            );
        }
    }
}
