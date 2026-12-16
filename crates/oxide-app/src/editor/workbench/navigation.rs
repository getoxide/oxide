//! Jumps, back and forward history, problems and Markdown links.

use super::*;

impl CodeWorkbenchView {
    pub fn open_markdown_link(&mut self, href: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(markdown_path) = self.active_path.clone() else {
            return;
        };
        match normalize_markdown_link(&markdown_path, href) {
            Some(MarkdownLink::External(url)) => {
                let callback = Rc::clone(&self.on_open_external_link);
                callback(url, window, cx);
            }
            Some(MarkdownLink::File(path)) => {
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
                if let Some(tab) = self.tabs.iter().find(|t| t.path == markdown_path) {
                    if slug.is_empty() {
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
                    let document = extract_frontmatter(&tab.preview_state.content);
                    let items = cached_local_markdown_items(&document.markdown);
                    let segments: Vec<MarkdownSegment> =
                        items.iter().map(|item| item.segment.clone()).collect();
                    let segment_ids = markdown_segment_ids(&segments);
                    if let Some((segment_id, source_range, _plain_title)) =
                        find_markdown_heading(&items, &segment_ids, &slug)
                    {
                        let key = SharedString::from(format!(
                            "code-markdown-preview:{}:{}",
                            tab.path,
                            segment_id.key()
                        ));
                        if let Some(state) = self.markdown_views.borrow().get(&key) {
                            let target_offset = state
                                .read(cx)
                                .rendered_text()
                                .range_for_source(source_range)
                                .map(|r| r.start);
                            if let Some(offset) = target_offset {
                                state.update(
                                    cx,
                                    |s, cx| {
                                        if s.reveal_range(offset..offset, cx).is_err() {}
                                    },
                                );
                                cx.notify();
                            }
                        }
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
        let pos = tab.editor_state.read(cx).cursor_position();
        Some(NavLocation {
            path: tab.path.clone(),
            line: pos.line,
            col: pos.character,
        })
    }

    fn push_nav_back(&mut self, loc: NavLocation) {
        if self.nav_back.back() == Some(&loc) {
            return;
        }
        if self.nav_back.len() >= NAV_HISTORY_CAP {
            self.nav_back.pop_front();
        }
        self.nav_back.push_back(loc);
    }

    fn push_nav_forward(&mut self, loc: NavLocation) {
        if self.nav_forward.last() == Some(&loc) {
            return;
        }
        if self.nav_forward.len() >= NAV_HISTORY_CAP {
            self.nav_forward.remove(0);
        }
        self.nav_forward.push(loc);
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
        if let Some(origin) = self.current_nav_location(cx)
            && origin != target
        {
            self.push_nav_back(origin);
            self.nav_forward.clear();
        }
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
            .tabs
            .iter()
            .find(|tab| tab.path == rel_path)
            .is_none_or(|tab| !tab.has_text_buffer())
        {
            return;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == rel_path)
            && tab.view_mode == FileViewMode::Preview
        {
            tab.view_mode = FileViewMode::Code;
            tab.split_requested = false;
        }
        if let Some(tab) = self.tabs.iter().find(|t| t.path == rel_path) {
            if tab.loading {
                self.pending_jump = Some(PendingJump {
                    path: rel_path.to_string(),
                    line,
                    col,
                });
            } else {
                let pos = EditorPosition::new(line, col);
                tab.editor_state.update(cx, |s, cx| {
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
        let cursor = tab.editor_state.read(cx).cursor_position();
        let Some(target) = next_problem_target(&diags, cursor, forward) else {
            return;
        };
        tab.editor_state.update(cx, |s, cx| {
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
        let Some(target) = self.nav_back.pop_back() else {
            return;
        };
        if let Some(current) = self.current_nav_location(cx) {
            self.push_nav_forward(current);
        }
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
        let Some(target) = self.nav_forward.pop() else {
            return;
        };
        if let Some(current) = self.current_nav_location(cx) {
            self.push_nav_back(current);
        }
        self.jump_to_internal(&target.path, target.line, target.col, window, cx);
    }
}
