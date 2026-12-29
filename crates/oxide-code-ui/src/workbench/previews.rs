//! Preview modes and the background work behind rendered previews.

use super::*;

struct MermaidDiagramRequest {
    markdown_path: String,
    segment_id: MarkdownSegmentId,
    source: String,
    palette: oxide_ui::theme::OxidePalette,
    key: MermaidCacheKey,
    generation: u64,
    renderer: SvgRenderer,
}

const PREVIEW_DEBOUNCE_MS: u64 = 200;

fn decode_local_markdown_image(
    format: ImageFormat,
    bytes: Vec<u8>,
) -> Result<DecodedRasterImage, String> {
    if format != ImageFormat::Svg {
        return decode_raster_image(format, bytes);
    }
    let source = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    let natural_size = svg_dimensions(source)?;
    Ok((
        std::sync::Arc::new(gpui_kit::Image::from_bytes(ImageFormat::Svg, bytes)),
        natural_size,
    ))
}

type RenderedMermaidFrame = (std::sync::Arc<RenderImage>, MermaidSvg);

fn render_mermaid_frame(
    source: &str,
    palette: oxide_ui::theme::OxidePalette,
    renderer: &SvgRenderer,
) -> Result<RenderedMermaidFrame, String> {
    let rendered = render_cached(source, palette)?;
    let image = renderer
        .render_single_frame(rendered.svg.as_bytes(), 1.0)
        .map_err(|error| error.to_string())?;
    Ok((image, rendered))
}

impl CodeWorkbenchView {
    pub fn set_active_view_mode(
        &mut self,
        mode: FileViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.accepts_view_mode(mode) {
            return;
        }
        let focus_handle = self.focus_handle.clone();
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let editor = tab.buffer.editor_state.clone();
        tab.set_view_mode(mode, || editor.read(cx).value().to_string());
        if mode == FileViewMode::Preview {
            focus_handle.focus(window, cx);
        } else {
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
        let is_svg = tab.preview_capability.is_svg();
        let is_mermaid = tab.preview_capability.is_mermaid();
        let rel_path = tab.path.clone();
        if matches!(mode, FileViewMode::Preview | FileViewMode::Split) {
            self.reconcile_markdown_images(&rel_path, cx);
            self.reconcile_mermaid_diagrams(&rel_path, cx);
            if is_svg {
                self.refresh_vector_preview(&rel_path, cx);
            }
            if is_mermaid {
                self.refresh_vector_preview(&rel_path, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn reveal_active_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.active_tab_mut() else {
            return false;
        };
        if !tab.has_text_buffer() {
            return false;
        }
        tab.leave_preview();
        let editor = tab.buffer.editor_state.clone();
        editor.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
        true
    }

    pub(super) fn handle_preview_scroll_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mods = &ev.keystroke.modifiers;
        if mods.alt || mods.shift {
            return false;
        }
        let key = ev.keystroke.key.as_str();
        if matches!(key, "pageup" | "pagedown") && (mods.control || mods.platform) {
            return false;
        }
        if !matches!(key, "up" | "down" | "pageup" | "pagedown" | "home" | "end") {
            return false;
        }
        let Some(tab) = self.active_tab() else {
            return false;
        };
        let is_focused = match tab.view_mode {
            FileViewMode::Preview => self.focus_handle.contains_focused(window, cx),
            FileViewMode::Split => {
                self.focus_handle.contains_focused(window, cx)
                    && !tab
                        .buffer
                        .editor_state
                        .read(cx)
                        .focus_handle(cx)
                        .contains_focused(window, cx)
                    && self.model.rename().is_none_or(|p| {
                        !p.input
                            .field
                            .read(cx)
                            .focus_handle(cx)
                            .contains_focused(window, cx)
                    })
            }
            FileViewMode::Code => return false,
        };
        if !is_focused {
            return false;
        }
        let (scroll_handle, animator, is_markdown) =
            if tab.preview_capability.is_markdown() || tab.preview_capability.is_mermaid() {
                (
                    tab.preview_state.markdown_scroll_handle.clone(),
                    tab.preview_state.markdown_smooth_scroll.clone(),
                    true,
                )
            } else if tab.preview_capability.delimited_kind().is_some() {
                (
                    tab.preview_state.delimited_scroll_handle.clone(),
                    tab.preview_state.delimited_smooth_scroll.clone(),
                    false,
                )
            } else {
                return false;
            };
        // A virtualized Markdown preview scrolls through its `ListState`, not the `ScrollHandle`
        // the delimited and Mermaid previews still use.
        let list_state = tab.preview_state.markdown_list_state.clone();
        let on_list = tab.preview_capability.is_markdown() && list_state.item_count() > 0;
        let max_y = if on_list {
            f32::from(list_state.max_offset_for_scrollbar().y.max(px(0.0)))
        } else {
            f32::from(scroll_handle.max_offset().y.max(px(0.0)))
        };
        let viewport_h = if on_list {
            f32::from(list_state.viewport_bounds().size.height)
        } else {
            f32::from(scroll_handle.bounds().size.height)
        };
        let page_step = if viewport_h > 40.0 {
            (viewport_h * 0.85).max(40.0)
        } else {
            320.0
        };
        const LINE_SCROLL_STEP: f32 = 48.0;
        let base_y = if on_list {
            crate::preview_state::smooth_scroll_anchor_list_y(&animator, &list_state)
        } else {
            smooth_scroll_anchor_y(&animator, &scroll_handle)
        };
        let (target_y, duration_secs) = match key {
            "up" => ((base_y + LINE_SCROLL_STEP).clamp(-max_y, 0.0), 0.12),
            "down" => ((base_y - LINE_SCROLL_STEP).clamp(-max_y, 0.0), 0.12),
            "pageup" => ((base_y + page_step).clamp(-max_y, 0.0), 0.22),
            "pagedown" => ((base_y - page_step).clamp(-max_y, 0.0), 0.22),
            "home" => (
                0.0,
                (0.22 + (base_y.abs() / 4000.0) * 0.12).clamp(0.22, 0.34),
            ),
            "end" => (
                -max_y,
                (0.22 + ((-max_y - base_y).abs() / 4000.0) * 0.12).clamp(0.22, 0.34),
            ),
            _ => return false,
        };
        if on_list {
            if let Some(tab) = self.active_tab_mut() {
                tab.preview_state.markdown_middle_scroll = None;
            }
            crate::preview_state::start_smooth_list_scroll(
                &animator,
                &list_state,
                target_y,
                duration_secs,
                window,
                cx,
            );
            window.refresh();
            cx.notify();
            return true;
        }
        if let Some(tab) = self.active_tab_mut() {
            if is_markdown {
                tab.preview_state.markdown_middle_scroll = None;
            } else {
                tab.preview_state.delimited_middle_scroll = None;
            }
        }
        start_smooth_scroll(
            &animator,
            &scroll_handle,
            target_y,
            duration_secs,
            window,
            cx,
        );
        cx.notify();
        true
    }

    pub(super) fn refresh_vector_preview(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        let kind = match tab.preview_capability {
            PreviewCapability::DualMode(
                kind @ (crate::preview::PreviewKind::Svg | crate::preview::PreviewKind::Mermaid),
            ) => kind,
            _ => return,
        };
        tab.preview_state.vector_generation = tab.preview_state.vector_generation.wrapping_add(1);
        let generation = tab.preview_state.vector_generation;
        let source = tab.preview_state.content.clone();
        let palette = OxideTheme::read(cx).palette;
        let renderer = cx.svg_renderer();
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if kind == crate::preview::PreviewKind::Svg {
                        let natural_size = svg_dimensions(&source)?;
                        let image = renderer
                            .render_single_frame(source.as_bytes(), 1.0)
                            .map_err(|error| error.to_string())?;
                        Ok::<_, String>((image, natural_size))
                    } else {
                        let (image, rendered) = render_mermaid_frame(&source, palette, &renderer)?;
                        Ok((image, rendered.natural_size))
                    }
                })
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some(tab) = this.model.tab_mut(&path) else {
                    return;
                };
                if tab.preview_state.vector_generation != generation {
                    return;
                }
                tab.preview_state.vector_task = None;
                match result {
                    Ok((image, natural_size)) => {
                        tab.preview_state.vector_error = None;
                        if let Some(inspection) = &tab.preview_state.image_inspection {
                            inspection.update(cx, |inspection, cx| {
                                inspection.set_rendered_image(image, natural_size, cx);
                            });
                        } else {
                            tab.preview_state.image_inspection = Some(cx.new(|cx| {
                                ImageInspectionState::new_rendered("image", image, natural_size, cx)
                            }));
                        }
                    }
                    Err(error) => tab.preview_state.vector_error = Some(error),
                }
                cx.notify();
            });
        });
        if let Some(tab) = self.model.tab_mut(rel_path) {
            tab.preview_state.vector_task = Some(task);
        }
    }

    /// Asks for the tags the release badges of a Markdown file show. The file is not trusted, so it
    /// can name only a few repositories; the badges of the others say `unavailable`.
    fn request_release_tags(&self, rel_path: &str, cx: &mut Context<Self>) {
        const MAX_REPOSITORIES: usize = 8;
        let Some(tab) = self.model.tab(rel_path) else {
            return;
        };
        if !tab.preview_capability.is_markdown() {
            return;
        }
        let document = extract_frontmatter(&tab.preview_state.content);
        let mut repos = BTreeSet::new();
        for item in cached_local_markdown_items(&document.markdown).iter() {
            if let MarkdownSegment::Image { url, .. } = &item.segment
                && let Some(badge) = parse_release_badge(url)
            {
                repos.insert(badge.repo);
                if repos.len() == MAX_REPOSITORIES {
                    break;
                }
            }
        }
        for repo in repos {
            ReleaseTags::request(&repo, cx);
        }
    }

    pub(super) fn reconcile_mermaid_diagrams(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        self.request_release_tags(rel_path, cx);
        let palette = OxideTheme::read(cx).palette;
        let mut loads = Vec::new();
        {
            let Some(tab) = self.model.tab_mut(rel_path) else {
                return;
            };
            if !tab.preview_capability.is_markdown() {
                for (_, diagram) in tab.preview_state.mermaid_diagrams.drain() {
                    diagram.release_textures(cx);
                }
                return;
            }
            let document = extract_frontmatter(&tab.preview_state.content);
            let items = cached_local_markdown_items(&document.markdown);
            let segments: Vec<MarkdownSegment> =
                items.iter().map(|item| item.segment.clone()).collect();
            let requested: HashMap<MarkdownSegmentId, (String, MermaidCacheKey)> = segments
                .iter()
                .zip(markdown_segment_ids(&segments))
                .filter_map(|(segment, segment_id)| match segment {
                    MarkdownSegment::Mermaid { source } => {
                        Some((segment_id, (source.clone(), cache_key(source, palette))))
                    }
                    _ => None,
                })
                .collect();
            tab.preview_state
                .mermaid_diagrams
                .retain(|segment_id, diagram| {
                    let kept = requested
                        .get(segment_id)
                        .is_some_and(|(_, key)| *key == diagram.key());
                    if !kept {
                        diagram.release_textures(cx);
                    }
                    kept
                });
            for (segment_id, (source, key)) in requested {
                if tab.preview_state.mermaid_diagrams.contains_key(&segment_id) {
                    continue;
                }
                tab.preview_state.mermaid_generation =
                    tab.preview_state.mermaid_generation.wrapping_add(1);
                let generation = tab.preview_state.mermaid_generation;
                tab.preview_state
                    .mermaid_diagrams
                    .insert(segment_id, LocalMermaidDiagram::Loading { key, generation });
                loads.push((segment_id, source, key, generation));
            }
        }

        let renderer = cx.svg_renderer();
        for (segment_id, source, key, generation) in loads {
            self.load_mermaid_diagram(
                MermaidDiagramRequest {
                    markdown_path: rel_path.to_string(),
                    segment_id,
                    source,
                    palette,
                    key,
                    generation,
                    renderer: renderer.clone(),
                },
                cx,
            );
        }
    }

    fn load_mermaid_diagram(&mut self, request: MermaidDiagramRequest, cx: &mut Context<Self>) {
        let MermaidDiagramRequest {
            markdown_path,
            segment_id,
            source,
            palette,
            key,
            generation,
            renderer,
        } = request;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { render_mermaid_frame(&source, palette, &renderer) })
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some(tab) = this.model.tab_mut(&markdown_path) else {
                    return;
                };
                if !matches!(
                    tab.preview_state.mermaid_diagrams.get(&segment_id),
                    Some(LocalMermaidDiagram::Loading {
                        key: current_key,
                        generation: current_generation,
                    }) if *current_key == key && *current_generation == generation
                ) {
                    return;
                }
                let state = match result {
                    Ok((image, rendered)) => LocalMermaidDiagram::Loaded {
                        key,
                        rendered,
                        image,
                        inline: InlineRaster::default(),
                    },
                    Err(error) => LocalMermaidDiagram::Failed { key, error },
                };
                tab.preview_state.mermaid_diagrams.insert(segment_id, state);
                cx.notify();
            });
        })
        .detach();
    }

    /// Rasterizes a diagram again, off the UI thread, at the size it has in the page.
    pub(super) fn request_mermaid_raster(
        &mut self,
        markdown_path: &str,
        segment_id: MarkdownSegmentId,
        size: gpui_kit::Size<DevicePixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(LocalMermaidDiagram::Loaded {
            key,
            rendered,
            inline,
            ..
        }) = self
            .model
            .tab_mut(markdown_path)
            .and_then(|tab| tab.preview_state.mermaid_diagrams.get_mut(&segment_id))
        else {
            return;
        };
        if inline.task.is_some() || inline.requested == Some(size) {
            return;
        }
        inline.requested = Some(size);
        let key = *key;
        let svg = std::sync::Arc::clone(&rendered.svg);
        let markdown_path = markdown_path.to_string();
        let renderer = cx.svg_renderer();
        inline.task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let parsed = renderer.parse_svg(svg.as_bytes())?;
                    renderer.render_parsed(&parsed, SvgSize::ExactSize(size))
                })
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some(LocalMermaidDiagram::Loaded {
                    key: current_key,
                    image: first_drawn,
                    inline,
                    ..
                }) = this
                    .model
                    .tab_mut(&markdown_path)
                    .and_then(|tab| tab.preview_state.mermaid_diagrams.get_mut(&segment_id))
                else {
                    return;
                };
                if *current_key != key {
                    return;
                }
                inline.task = None;
                // The SVG was already rasterized once, so on an error the page keeps that image.
                if let Ok(image) = result {
                    let replaced = inline.image.replace(image);
                    let replaced = replaced.unwrap_or_else(|| std::sync::Arc::clone(first_drawn));
                    cx.drop_image(replaced, None);
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn reconcile_markdown_images(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let mut loads = Vec::new();
        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        if !tab.preview_capability.is_markdown() {
            tab.preview_state.markdown_images.clear();
            return;
        }
        let document = extract_frontmatter(&tab.preview_state.content);
        let items = cached_local_markdown_items(&document.markdown);
        let mut referenced = BTreeSet::new();
        // Both themes' images are loaded, so that a theme change shows the other one at once.
        for segment in items
            .iter()
            .flat_map(|item| [true, false].map(|is_dark| item.segment_for_theme(is_dark)))
        {
            let MarkdownSegment::Image { url, .. } = segment else {
                continue;
            };
            let Some(path) = normalize_markdown_image(rel_path, &url) else {
                continue;
            };
            if markdown_image_format(&path).is_some() {
                referenced.insert(path);
            }
        }
        tab.preview_state
            .markdown_images
            .retain(|path, _| referenced.contains(path));
        for path in referenced {
            if tab.preview_state.markdown_images.contains_key(&path) {
                continue;
            }
            tab.preview_state.markdown_image_generation =
                tab.preview_state.markdown_image_generation.wrapping_add(1);
            let generation = tab.preview_state.markdown_image_generation;
            let format = markdown_image_format(&path);
            tab.preview_state
                .markdown_images
                .insert(path.clone(), LocalMarkdownImage::Loading(generation));
            if let Some(format) = format {
                loads.push((path, format, generation));
            }
        }
        let added_loads = !loads.is_empty();
        for (path, format, generation) in loads {
            self.load_markdown_image(rel_path, path, format, generation, cx);
        }
        if added_loads {
            self.rewatch_open_tabs(cx);
        }
    }

    fn load_markdown_image(
        &mut self,
        markdown_path: &str,
        path: String,
        format: ImageFormat,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let markdown_path = markdown_path.to_string();
        let source = self.source();
        let path_for_work = path.clone();
        run_core(
            cx,
            move |core| {
                let read = source.read_binary_file(&core, &path_for_work);
                match read {
                    Ok(BinaryFileRead::Loaded(content)) => {
                        let bytes = content.into_bytes();
                        let fingerprint = crate::preview_state::bytes_fingerprint(&bytes);
                        decode_local_markdown_image(format, bytes)
                            .map(|(image, natural_size)| (image, natural_size, fingerprint))
                            .map_err(RasterPreviewError::Decode)
                    }
                    Ok(BinaryFileRead::TooLarge { size, limit }) => {
                        Err(RasterPreviewError::TooLarge { size, limit })
                    }
                    Err(error) => Err(RasterPreviewError::Read(error.to_string())),
                }
            },
            move |this, result, cx| {
                let Some(tab) = this.model.tab_mut(&markdown_path) else {
                    return;
                };
                if !matches!(
                    tab.preview_state.markdown_images.get(&path),
                    Some(LocalMarkdownImage::Loading(current)) if *current == generation
                ) {
                    return;
                }
                let state = match result {
                    Ok((image, natural_size, fingerprint)) => LocalMarkdownImage::Loaded {
                        image,
                        natural_size,
                        fingerprint,
                    },
                    Err(error) => LocalMarkdownImage::Failed(error),
                };
                tab.preview_state.markdown_images.insert(path, state);
                cx.notify();
            },
        )
        .detach();
    }

    /// Re-checks loaded local images embedded inside open Markdown tabs and swaps any that changed
    /// on disk without flashing a loading state.
    pub(super) fn refresh_changed_markdown_images(&mut self, cx: &mut Context<Self>) {
        let mut checks = Vec::new();
        for tab in self.model.tabs() {
            if tab.loading || !tab.preview_capability.is_markdown() {
                continue;
            }
            for (img_path, state) in &tab.preview_state.markdown_images {
                if let LocalMarkdownImage::Loaded { fingerprint, .. } = state
                    && let Some(format) = markdown_image_format(img_path)
                {
                    checks.push((tab.path.clone(), img_path.clone(), format, *fingerprint));
                }
            }
        }
        if checks.is_empty() {
            return;
        }
        let source = self.source();
        run_core(
            cx,
            move |core| {
                let mut updates = Vec::new();
                for (md_path, img_path, format, prev_fp) in checks {
                    match source.read_binary_file(&core, &img_path) {
                        Ok(BinaryFileRead::Loaded(content)) => {
                            let bytes = content.into_bytes();
                            let new_fp = crate::preview_state::bytes_fingerprint(&bytes);
                            if new_fp != prev_fp {
                                let state = decode_local_markdown_image(format, bytes)
                                    .map(|(image, natural_size)| (image, natural_size, new_fp))
                                    .map_err(RasterPreviewError::Decode);
                                updates.push((md_path, img_path, state));
                            }
                        }
                        Ok(BinaryFileRead::TooLarge { size, limit }) => {
                            updates.push((
                                md_path,
                                img_path,
                                Err(RasterPreviewError::TooLarge { size, limit }),
                            ));
                        }
                        Err(error) => {
                            updates.push((
                                md_path,
                                img_path,
                                Err(RasterPreviewError::Read(error.to_string())),
                            ));
                        }
                    }
                }
                Ok::<_, oxide_core::Error>(updates)
            },
            move |this, result, cx| {
                let Ok(updates) = result else {
                    return;
                };
                let mut changed = false;
                for (md_path, img_path, state) in updates {
                    let Some(tab) = this.model.tab_mut(&md_path) else {
                        continue;
                    };
                    if !tab.preview_state.markdown_images.contains_key(&img_path) {
                        continue;
                    }
                    let next = match state {
                        Ok((image, natural_size, fingerprint)) => LocalMarkdownImage::Loaded {
                            image,
                            natural_size,
                            fingerprint,
                        },
                        Err(error) => LocalMarkdownImage::Failed(error),
                    };
                    tab.preview_state.markdown_images.insert(img_path, next);
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub(super) fn schedule_dual_mode_preview(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        if tab.view_mode != FileViewMode::Split {
            return;
        }
        let generation = tab.next_preview_generation();
        let content = tab.editor_text(cx);
        tab.preview_state.update_task = None;
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(PREVIEW_DEBOUNCE_MS))
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some(tab) = this.model.tab_mut(&path) else {
                    return;
                };
                if tab.apply_debounced_preview(generation, content) {
                    this.reconcile_markdown_images(&path, cx);
                    this.reconcile_mermaid_diagrams(&path, cx);
                    this.refresh_vector_preview(&path, cx);
                    cx.notify();
                }
            });
        });
        if let Some(tab) = self.model.tab_mut(rel_path) {
            tab.preview_state.update_task = Some(task);
        }
    }

    pub(super) fn on_toggle_split_focus_action(
        &mut self,
        _: &ToggleSplitFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.view_mode != FileViewMode::Split {
            return;
        }
        let editor_focus = tab.buffer.editor_state.read(cx).focus_handle(cx);
        if editor_focus.contains_focused(window, cx) {
            if let Some(inspection) = &tab.preview_state.image_inspection {
                let insp_focus = inspection.read(cx).focus_handle().clone();
                insp_focus.focus(window, cx);
            } else {
                self.split_preview_focus.focus(window, cx);
            }
        } else {
            editor_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn on_toggle_preview_action(
        &mut self,
        _: &TogglePreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mode) = self.active_view_mode() else {
            return;
        };
        let next = if mode == FileViewMode::Code {
            FileViewMode::Preview
        } else {
            FileViewMode::Code
        };
        self.set_active_view_mode(next, window, cx);
    }

    pub(super) fn on_toggle_split_preview_action(
        &mut self,
        _: &ToggleSplitPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.maximized_code() {
            return;
        }
        let next = if self.active_view_mode() == Some(FileViewMode::Split) {
            FileViewMode::Preview
        } else {
            FileViewMode::Split
        };
        self.set_active_view_mode(next, window, cx);
    }
}
