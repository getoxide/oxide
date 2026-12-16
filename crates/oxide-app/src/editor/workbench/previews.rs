//! Preview modes and the background work behind rendered previews.

use super::*;

struct MermaidDiagramRequest {
    markdown_path: String,
    segment_id: MarkdownSegmentId,
    source: String,
    palette: crate::theme::OxidePalette,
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

type RenderedMermaidFrame = (std::sync::Arc<RenderImage>, Option<(u32, u32)>);

fn render_mermaid_frame(
    source: &str,
    palette: crate::theme::OxidePalette,
    renderer: &SvgRenderer,
) -> Result<RenderedMermaidFrame, String> {
    let rendered = render_cached(source, palette)?;
    let image = renderer
        .render_single_frame(rendered.svg.as_bytes(), 1.0)
        .map_err(|error| error.to_string())?;
    Ok((image, rendered.natural_size))
}

impl CodeWorkbenchView {
    pub fn set_active_view_mode(
        &mut self,
        mode: FileViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus_handle = self.focus_handle.clone();
        let maximized_code = self.maximized_code;
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if !tab.preview_capability.is_dual_mode()
            || (mode == FileViewMode::Split && !maximized_code)
        {
            return;
        }
        tab.split_requested = mode == FileViewMode::Split;
        if matches!(mode, FileViewMode::Preview | FileViewMode::Split) {
            tab.preview_state.content = tab.editor_text(cx);
            tab.refresh_delimited_table();
        }
        if mode == FileViewMode::Preview {
            focus_handle.focus(window, cx);
        } else {
            let editor = tab.editor_state.clone();
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
        tab.view_mode = mode;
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
        if tab.view_mode == FileViewMode::Preview {
            tab.view_mode = FileViewMode::Code;
            tab.split_requested = false;
        }
        let editor = tab.editor_state.clone();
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
                        .editor_state
                        .read(cx)
                        .focus_handle(cx)
                        .contains_focused(window, cx)
                    && self.rename_prompt.as_ref().is_none_or(|p| {
                        !p.input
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
        let max_y = f32::from(scroll_handle.max_offset().y.max(px(0.0)));
        let viewport_h = f32::from(scroll_handle.bounds().size.height);
        let page_step = if viewport_h > 40.0 {
            (viewport_h * 0.85).max(40.0)
        } else {
            320.0
        };
        const LINE_SCROLL_STEP: f32 = 48.0;
        let base_y = smooth_scroll_anchor_y(&animator, &scroll_handle);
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
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == rel_path) else {
            return;
        };
        let kind = match tab.preview_capability {
            PreviewCapability::DualMode(
                kind @ (crate::editor::preview::PreviewKind::Svg
                | crate::editor::preview::PreviewKind::Mermaid),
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
                    if kind == crate::editor::preview::PreviewKind::Svg {
                        let natural_size = svg_dimensions(&source)?;
                        let image = renderer
                            .render_single_frame(source.as_bytes(), 1.0)
                            .map_err(|error| error.to_string())?;
                        Ok::<_, String>((image, natural_size))
                    } else {
                        render_mermaid_frame(&source, palette, &renderer)
                    }
                })
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|tab| tab.path == path) else {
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
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == rel_path) {
            tab.preview_state.vector_task = Some(task);
        }
    }

    pub(super) fn reconcile_mermaid_diagrams(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let palette = OxideTheme::read(cx).palette;
        let mut loads = Vec::new();
        {
            let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == rel_path) else {
                return;
            };
            if !tab.preview_capability.is_markdown() {
                tab.preview_state.mermaid_diagrams.clear();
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
                    requested
                        .get(segment_id)
                        .is_some_and(|(_, key)| *key == diagram.key())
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
                let Some(tab) = this.tabs.iter_mut().find(|tab| tab.path == markdown_path) else {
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
                    Ok((image, natural_size)) => LocalMermaidDiagram::Loaded {
                        key,
                        image,
                        natural_size,
                    },
                    Err(error) => LocalMermaidDiagram::Failed { key, error },
                };
                tab.preview_state.mermaid_diagrams.insert(segment_id, state);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reconcile_markdown_images(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let mut loads = Vec::new();
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == rel_path) else {
            return;
        };
        if !tab.preview_capability.is_markdown() {
            tab.preview_state.markdown_images.clear();
            return;
        }
        let document = extract_frontmatter(&tab.preview_state.content);
        let items = cached_local_markdown_items(&document.markdown);
        let mut referenced = BTreeSet::new();
        for item in items.iter() {
            let MarkdownSegment::Image { url, .. } = &item.segment else {
                continue;
            };
            let Some(path) = normalize_markdown_image(rel_path, url) else {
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
        for (path, format, generation) in loads {
            self.load_markdown_image(rel_path, path, format, generation, cx);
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
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let path_for_work = path.clone();
        run_core(
            cx,
            move |core| {
                let read = match project_id {
                    Some(pid) => core.read_binary_file(pid, &path_for_work),
                    None => core.read_folder_binary_file(&root_path, &path_for_work),
                };
                match read {
                    Ok(BinaryFileRead::Loaded(content)) => {
                        decode_local_markdown_image(format, content.into_bytes())
                            .map_err(RasterPreviewError::Decode)
                    }
                    Ok(BinaryFileRead::TooLarge { size, limit }) => {
                        Err(RasterPreviewError::TooLarge { size, limit })
                    }
                    Err(error) => Err(RasterPreviewError::Read(error.to_string())),
                }
            },
            move |this, result, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|tab| tab.path == markdown_path) else {
                    return;
                };
                if !matches!(
                    tab.preview_state.markdown_images.get(&path),
                    Some(LocalMarkdownImage::Loading(current)) if *current == generation
                ) {
                    return;
                }
                let state = match result {
                    Ok((image, natural_size)) => LocalMarkdownImage::Loaded {
                        image,
                        natural_size,
                    },
                    Err(error) => LocalMarkdownImage::Failed(error),
                };
                tab.preview_state.markdown_images.insert(path, state);
                cx.notify();
            },
        )
        .detach();
    }

    pub(super) fn schedule_dual_mode_preview(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == rel_path) else {
            return;
        };
        if tab.view_mode != FileViewMode::Split {
            return;
        }
        tab.preview_state.update_generation = tab.preview_state.update_generation.wrapping_add(1);
        let generation = tab.preview_state.update_generation;
        let content = tab.editor_text(cx);
        tab.preview_state.update_task = None;
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(PREVIEW_DEBOUNCE_MS))
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|tab| tab.path == path) else {
                    return;
                };
                if tab.preview_state.update_generation == generation
                    && tab.view_mode == FileViewMode::Split
                {
                    tab.preview_state.content = content;
                    tab.refresh_delimited_table();
                    this.reconcile_markdown_images(&path, cx);
                    this.reconcile_mermaid_diagrams(&path, cx);
                    this.refresh_vector_preview(&path, cx);
                    cx.notify();
                }
            });
        });
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == rel_path) {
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
        let editor_focus = tab.editor_state.read(cx).focus_handle(cx);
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
        if !self.maximized_code {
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
