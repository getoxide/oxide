//! Jumps, back and forward history, problems and Markdown links.

use super::*;

impl CodeWorkbenchView {
    pub fn open_markdown_link(&mut self, href: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(markdown_path) = self.model.active_path().map(str::to_string) else {
            return;
        };
        match normalize_markdown_link(&markdown_path, href) {
            Some(MarkdownLink::External(url)) => {
                let callback = Rc::clone(&self.on_open_external_link);
                callback(url, window, cx);
            }
            Some(MarkdownLink::File(path)) => {
                if path == markdown_path
                    && let Some((_, fragment)) = href.split_once('#')
                {
                    let anchor = format!("#{fragment}");
                    self.open_markdown_link(&anchor, window, cx);
                    return;
                }
                let project_id = self.project_id;
                let root_path = self.root_path.clone();
                let path_for_read = path.clone();
                run_core_in(
                    window,
                    cx,
                    move |core| match project_id {
                        Some(pid) => core.read_file(pid, &path_for_read),
                        None => core.read_folder_file(&root_path, &path_for_read),
                    },
                    move |this, result, window, cx| match result {
                        Ok(_) => this.open_file(path, true, window, cx),
                        Err(err) => {
                            this.save_error =
                                Some(format!("Couldn’t open the Markdown link safely: {err}"));
                            cx.notify();
                        }
                    },
                )
                .detach();
            }
            Some(MarkdownLink::Anchor(slug)) => {
                if let Some(tab) = self.model.tab(&markdown_path) {
                    // A virtualized Markdown preview scrolls through its `ListState`; the
                    // `ScrollHandle` only drives Mermaid errors and delimited previews.
                    let list_state = tab.preview_state.markdown_list_state.clone();
                    let on_list =
                        tab.preview_capability.is_markdown() && list_state.item_count() > 0;
                    if slug.is_empty() {
                        if on_list {
                            cancel_smooth_scroll(&tab.preview_state.markdown_smooth_scroll);
                            list_state.set_offset_from_scrollbar(point(px(0.0), px(0.0)));
                            window.refresh();
                            cx.notify();
                            return;
                        }
                        start_smooth_scroll(
                            &tab.preview_state.markdown_smooth_scroll,
                            &tab.preview_state.markdown_scroll_handle,
                            0.0,
                            0.26,
                            window,
                            cx,
                        );
                        cx.notify();
                        return;
                    }
                    cancel_smooth_scroll(&tab.preview_state.markdown_smooth_scroll);
                    let is_dark = OxideTheme::read(cx).palette.is_dark;
                    let document = extract_frontmatter(&tab.preview_state.content);
                    let items = cached_local_markdown_items(&document.markdown);
                    let segments: Vec<MarkdownSegment> = items
                        .iter()
                        .map(|item| item.segment_for_theme(is_dark))
                        .collect();
                    let segment_ids = markdown_segment_ids(&segments);
                    if let Some((segment_id, source_range, _plain_title)) =
                        find_markdown_heading(&items, &segment_ids, &slug)
                    {
                        let target = if on_list {
                            markdown_preview::resolve_markdown_heading_target(
                                &markdown_preview::MarkdownHeadingContext {
                                    tab_path: &tab.path,
                                    has_metadata: !document.metadata.is_empty(),
                                    items: &items,
                                    segments: &segments,
                                    segment_ids: &segment_ids,
                                    tables_mode: self.settings.markdown_tables,
                                    project_id: self.project_id,
                                },
                                segment_id,
                                source_range.clone(),
                            )
                        } else {
                            None
                        };
                        let (list_ix, key, local_source_range) = match target {
                            Some((list_ix, key, local_range)) => (Some(list_ix), key, local_range),
                            None => (
                                None,
                                SharedString::from(format!(
                                    "code-markdown-preview:{}:{}",
                                    tab.path,
                                    segment_id.key()
                                )),
                                source_range,
                            ),
                        };
                        if let Some(state) = self.markdown_views.borrow().get(&key) {
                            // Revealing a line that already shows does nothing, but an anchor
                            // brings its heading to the top wherever it is.
                            let painted = state.read(cx).bounds_for_source_offset(
                                local_source_range.start,
                                gpui_kit::base::text::CaretAffinity::Downstream,
                            );
                            if let Some(line) = painted {
                                if on_list {
                                    let max_y = f32::from(
                                        list_state.max_offset_for_scrollbar().y.max(px(0.0)),
                                    );
                                    let target_top = list_state.viewport_bounds().top() + px(24.0);
                                    let next_y =
                                        (f32::from(list_state.scroll_px_offset_for_scrollbar().y)
                                            + (f32::from(target_top) - f32::from(line.top())))
                                        .clamp(-max_y, 0.0);
                                    list_state
                                        .set_offset_from_scrollbar(point(px(0.0), px(next_y)));
                                } else {
                                    markdown_preview::scroll_line_to_top(
                                        &tab.preview_state.markdown_scroll_handle,
                                        line,
                                        window,
                                    );
                                }
                                window.refresh();
                                cx.notify();
                                return;
                            }
                            if !on_list {
                                let target_offset = state
                                    .read(cx)
                                    .rendered_text()
                                    .range_for_source(local_source_range)
                                    .map(|r| r.start);
                                if let Some(offset) = target_offset {
                                    state.update(cx, |s, cx| {
                                        if s.reveal_range(offset..offset, cx).is_err() {}
                                    });
                                    cx.notify();
                                }
                                return;
                            }
                        }
                        if on_list && let Some(list_ix) = list_ix {
                            // The heading is not painted (or its view was never built yet), so
                            // the list has to be moved to the block that holds it before that
                            // block can be measured.
                            list_state.scroll_to_reveal_item(list_ix);
                            window.refresh();
                            cx.notify();
                        }
                    } else {
                        self.save_error = Some(format!(
                            "Couldn’t find the heading #{slug} in this Markdown file."
                        ));
                        cx.notify();
                    }
                }
            }
            None => {
                self.save_error = Some(
                    "This Markdown link leaves the current folder or uses an unsupported scheme."
                        .to_string(),
                );
                cx.notify();
            }
        }
    }

    fn current_nav_location(&self, cx: &App) -> Option<NavLocation> {
        let tab = self.active_tab()?;
        if !tab.has_text_buffer() {
            return None;
        }
        let pos = tab.buffer.editor_state.read(cx).cursor_position();
        Some(NavLocation {
            path: tab.path.clone(),
            line: pos.line,
            col: pos.character,
        })
    }

    pub(super) fn handle_show_document(
        &mut self,
        params: &lsp_types::ShowDocumentParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root_path = self.root_path.clone();
        let uri = params.uri.clone();
        let pos = params
            .selection
            .map(|r| r.start)
            .unwrap_or_else(|| lsp_types::Position::new(0, 0));
        run_core_in(
            window,
            cx,
            move |_core| workspace_edit::resolve_project_uri(&root_path, &uri),
            move |this, result, window, cx| match result {
                Ok(rel_path) => {
                    this.jump_to(&rel_path, pos.line, pos.character, window, cx);
                }
                Err(err) => {
                    diag::best_effort("show_document", Err::<(), _>(err.clone()));
                    this.save_error = Some(err);
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn jump_to(
        &mut self,
        rel_path: &str,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = NavLocation {
            path: rel_path.to_string(),
            line,
            col,
        };
        let origin = self.current_nav_location(cx);
        self.model.record_jump(origin, &target);
        self.jump_to_internal(rel_path, line, col, window, cx);
    }

    fn jump_to_internal(
        &mut self,
        rel_path: &str,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file(rel_path.to_string(), true, window, cx);
        if self
            .model
            .tab(rel_path)
            .is_none_or(|tab| !tab.has_text_buffer())
        {
            return;
        }
        if let Some(tab) = self.model.tab_mut(rel_path) {
            tab.leave_preview();
        }
        if let Some(tab) = self.model.tab(rel_path) {
            if tab.loading {
                self.model.queue_jump(NavLocation {
                    path: rel_path.to_string(),
                    line,
                    col,
                });
            } else {
                let pos = EditorPosition::new(line, col);
                tab.buffer.editor_state.update(cx, |s, cx| {
                    s.unfold_at(pos, cx);
                    s.set_cursor_position(pos, window, cx);
                    s.focus(window, cx);
                });
            }
            cx.notify();
        }
    }

    fn navigate_problem(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reveal_active_editor(window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let diags = self.effective_diagnostics_for_tab(tab);
        let cursor = tab.buffer.editor_state.read(cx).cursor_position();
        let Some(target) = next_problem_target(&diags, cursor, forward) else {
            return;
        };
        tab.buffer.editor_state.update(cx, |s, cx| {
            s.unfold_at(target, cx);
            s.set_cursor_position(target, window, cx);
        });
        cx.notify();
    }

    pub(super) fn on_next_problem_action(
        &mut self,
        _: &NextProblem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_problem(true, window, cx);
    }

    pub(super) fn on_previous_problem_action(
        &mut self,
        _: &PreviousProblem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_problem(false, window, cx);
    }

    pub(super) fn on_jump_to_matching_bracket_action(
        &mut self,
        _: &JumpToMatchingBracket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_focused_editor(window, cx, |state, _window, cx| {
            let text = state.value().to_string();
            let cursor = state.cursor();
            if let Some(m) = find_matching_bracket(&text, cursor, &lang) {
                state.set_selected_range(m.jump_target..m.jump_target, cx);
            }
        });
    }

    pub(super) fn on_go_to_definition_action(
        &mut self,
        _: &GoToDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reveal_active_editor(window, cx) {
            return;
        }
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |s, cx| {
            s.focus(window, cx);
        });
        window.dispatch_action(Box::new(EditorGoToDefinition), cx);
    }

    pub(super) fn on_navigate_back_action(
        &mut self,
        _: &NavigateBack,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        if self.active_tab().is_none_or(|tab| !tab.has_text_buffer()) {
            cx.propagate();
            return;
        }
        let current = self.current_nav_location(cx);
        let Some(target) = self.model.go_back(current) else {
            return;
        };
        self.jump_to_internal(&target.path, target.line, target.col, window, cx);
    }

    pub(super) fn on_navigate_forward_action(
        &mut self,
        _: &NavigateForward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        if self.active_tab().is_none_or(|tab| !tab.has_text_buffer()) {
            cx.propagate();
            return;
        }
        let current = self.current_nav_location(cx);
        let Some(target) = self.model.go_forward(current) else {
            return;
        };
        self.jump_to_internal(&target.path, target.line, target.col, window, cx);
    }
}
