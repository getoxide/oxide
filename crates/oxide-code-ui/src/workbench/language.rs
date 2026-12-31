//! Language servers, Project trust, diagnostics, symbols and editor decorations.

use super::*;

impl CodeWorkbenchView {
    /// Returns all sorted diagnostics across the workspace (LSP + active fallback syntax
    /// diagnostics).
    pub fn all_problems_diagnostics(&self) -> Vec<FileDiagnostic> {
        let mut out = self.lsp.all_diagnostics();
        for tab in self.model.tabs() {
            if self.should_suppress_syntax_fallback(tab) {
                continue;
            }
            let uri = self.lsp.file_uri(&tab.path);
            if !self.lsp.diagnostics_for_uri(&uri).is_empty() {
                continue;
            }
            for diag in &tab.syntax_diagnostics {
                out.push(FileDiagnostic {
                    path: tab.path.clone(),
                    diagnostic: diag.clone(),
                });
            }
        }
        sort_file_diagnostics(&mut out);
        out
    }

    /// Returns diagnostics filtered by the current Problems drawer severity and scope filters.
    pub fn filtered_problems_diagnostics(&self) -> Vec<FileDiagnostic> {
        let all = self.all_problems_diagnostics();
        filter_file_diagnostics(
            &all,
            self.problems_severity_filter,
            self.problems_scope_filter,
            self.model.active_path(),
        )
    }

    fn start_lsp_for_open_tabs(&mut self, cx: &mut Context<Self>) {
        if self.trust_state != ProjectTrustState::Trusted {
            return;
        }
        let open_docs: Vec<(String, String, String, String)> = self
            .model
            .tabs()
            .iter()
            .filter_map(|tab| {
                if tab.binary || tab.loading {
                    return None;
                }
                let effective_lang = tab.effective_language();
                let srv = self.server_language_for(&effective_lang)?;
                let content = tab.editor_text(cx);
                Some((tab.path.clone(), effective_lang, srv, content))
            })
            .collect();
        for (path, effective_lang, srv, content) in open_docs {
            self.lsp
                .did_open(&path, &effective_lang, Some(&srv), content, cx, |v| {
                    &mut v.lsp
                });
        }
        self.sync_lsp_to_tabs(cx);
    }

    pub fn trust_project(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let res = CoreGlobal::read(cx).core.set_project_trusted(pid, true);
        match res {
            Ok(state) => {
                self.trust_state = state;
                self.trust_prompt_open = false;
                self.start_lsp_for_open_tabs(cx);
                cx.notify();
            }
            Err(err) => {
                diag::best_effort("set_project_trusted", Err::<(), _>(err));
            }
        }
    }

    pub fn restrict_project(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let res = CoreGlobal::read(cx).core.set_project_trusted(pid, false);
        match res {
            Ok(state) => {
                self.trust_state = state;
                self.trust_prompt_open = false;
                self.schedule_syntax_diagnostics_for_open_tabs(cx);
                cx.notify();
            }
            Err(err) => {
                diag::best_effort("set_project_trusted", Err::<(), _>(err));
            }
        }
    }

    pub fn revoke_project_trust(&mut self, cx: &mut Context<Self>) {
        let Some(pid) = self.project_id else {
            return;
        };
        let res = CoreGlobal::read(cx).core.set_project_trusted(pid, false);
        match res {
            Ok(state) => {
                self.trust_state = state;
                self.trust_prompt_open = false;
                self.lsp.stop_all(cx);
                self.sync_lsp_to_tabs(cx);
                self.schedule_syntax_diagnostics_for_open_tabs(cx);
                cx.notify();
            }
            Err(err) => {
                diag::best_effort("set_project_trusted", Err::<(), _>(err));
            }
        }
    }

    fn on_trust_dialog_closed(&mut self, cx: &mut Context<Self>) {
        self.trust_prompt_open = false;
        if self.trust_state == ProjectTrustState::Undecided {
            self.restrict_project(cx);
        }
    }

    pub(super) fn prompt_project_trust(
        &mut self,
        entity: Entity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.trust_prompt_open || self.trust_state != ProjectTrustState::Undecided {
            return;
        }
        self.trust_prompt_open = true;
        let entity_ok = entity.clone();
        let entity_cancel = entity.clone();
        let entity_close = entity;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity_ok = entity_ok.clone();
            let entity_cancel = entity_cancel.clone();
            let entity_close = entity_close.clone();
            alert
                .title("Trust this Project?")
                .description(
                    "Trusting enables language servers, which may run build scripts, proc macros, and workspace plugins from this repository. Restricted Mode keeps plain syntax highlighting without running workspace code.",
                )
                .confirm()
                .ok_text("Trust Project")
                .cancel_text("Continue in Restricted Mode")
                .on_ok(move |_, _, cx| {
                    entity_ok.update(cx, |this, cx| this.trust_project(cx));
                    true
                })
                .on_cancel(move |_, _, cx| {
                    entity_cancel.update(cx, |this, cx| this.restrict_project(cx));
                    true
                })
                .on_close(move |_, _, cx| {
                    entity_close.update(cx, |this, cx| this.on_trust_dialog_closed(cx));
                })
        });
    }

    pub(super) fn on_editor_changed(
        &mut self,
        rel_path: &str,
        state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Materialized once per keystroke and shared with the helpers below; `value()` rebuilds
        // the string from the rope, so re-reading the editor per helper is the expensive part.
        let (current, cursor) = {
            let s = state.read(cx);
            (s.text().to_string(), s.cursor())
        };
        self.dismiss_diagnostic_hover(cx);
        let key = self.dirty_key(rel_path);
        let Some(change) = self.model.apply_text(rel_path, &current) else {
            return;
        };
        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        if let Some(mut session) = tab.buffer.snippet_session.take() {
            if session.apply_text_change(&change.previous, &current) {
                tab.buffer.snippet_session = Some(session);
            }
        } else if let Some((insert_start, parsed)) = detect_inserted_snippet(
            &change.previous,
            &current,
            cursor,
            &tab.buffer.snippets.snapshot(),
        ) {
            let (session, initial_sel) = SnippetSession::start(&parsed, insert_start);
            tab.buffer.snippet_session = session;
            state.update(cx, |s, cx| s.set_selected_range(initial_sel, cx));
        }
        let effective_lang = tab.effective_language();
        let srv = self.server_language_for(&effective_lang);
        let model::TextChange {
            dirty,
            dirty_changed,
            was_unpinned,
            long_lines_changed,
            ..
        } = change;
        if long_lines_changed {
            // The edit crossed the long-line guard in either direction; re-apply the forced
            // wrap/whitespace options now so the guard takes effect (or lifts) immediately,
            // rather than at the next settings reload.
            self.apply_effective_editor_options(rel_path, window, cx);
        }
        if dirty_changed {
            CoreGlobal::read(cx).core.set_editor_dirty(key, dirty);
        }
        self.lsp
            .did_change(rel_path, srv.as_deref(), current.clone(), cx, |v| {
                &mut v.lsp
            });
        self.sync_tab_visuals_with_text(rel_path, Some(&current), true, false, cx);
        self.recompute_tab_git_hunks_debounced(rel_path, cx);
        self.refresh_tab_symbols_debounced(rel_path, cx);
        self.schedule_syntax_diagnostics(rel_path, cx);
        self.schedule_dual_mode_preview(rel_path, cx);
        self.schedule_auto_save(rel_path, cx);
        if dirty_changed || (dirty && was_unpinned) {
            cx.notify();
        }
    }

    pub(super) fn sync_all_tabs_visuals(&mut self, force_colors: bool, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.model.tabs().iter().map(|t| t.path.clone()).collect();
        for path in paths {
            self.sync_tab_visuals(&path, true, force_colors, cx);
        }
    }

    pub(super) fn sync_tab_visuals(
        &mut self,
        rel_path: &str,
        full_rescan: bool,
        force_colors: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync_tab_visuals_with_text(rel_path, None, full_rescan, force_colors, cx);
    }

    /// [`Self::sync_tab_visuals`] reusing a buffer snapshot the caller already holds, so callers
    /// that just read the editor do not pay for a second materialization of the same text.
    fn sync_tab_visuals_with_text(
        &mut self,
        rel_path: &str,
        snapshot: Option<&str>,
        full_rescan: bool,
        force_colors: bool,
        cx: &mut Context<Self>,
    ) {
        let palette = OxideTheme::read(cx).palette;
        let colorize = self.settings.bracket_pair_colorization;
        let Some(tab_idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.model.tabs()[tab_idx].loading || self.model.tabs()[tab_idx].binary {
            return;
        }
        let lang = self.model.tabs()[tab_idx].effective_language();
        let (text, sel): (std::borrow::Cow<'_, str>, _) = {
            let state = self.model.tabs()[tab_idx].buffer.editor_state.read(cx);
            let sel = state.selected_range();
            let text = match snapshot {
                Some(s) => std::borrow::Cow::Borrowed(s),
                None => std::borrow::Cow::Owned(state.value().to_string()),
            };
            (text, sel)
        };

        if full_rescan {
            let pairs = scan_brackets(&text, &lang);
            let color_coll = self.model.tabs()[tab_idx]
                .buffer
                .bracket_color_decorations
                .clone();
            if colorize {
                let colors = bracket_pair_colors(&palette);
                let mut decs = Vec::with_capacity(pairs.len() * 2);
                for pair in &pairs {
                    let color = colors[pair.depth % colors.len()];
                    let style = HighlightStyle {
                        color: Some(color),
                        ..Default::default()
                    };
                    decs.push(TextDecoration::new(pair.open.clone(), style));
                    decs.push(TextDecoration::new(pair.close.clone(), style));
                }
                color_coll.set(decs, cx);
            } else {
                color_coll.clear(cx);
            }
            self.model.tabs_mut()[tab_idx].buffer.cached_bracket_pairs = pairs;
        }

        let match_ranges = if sel.is_empty() {
            find_matching_bracket_in_pairs(
                &self.model.tabs()[tab_idx].buffer.cached_bracket_pairs,
                sel.start,
            )
            .map(|m| vec![m.bracket, m.matching])
            .unwrap_or_default()
        } else {
            Vec::new()
        };

        if force_colors
            || match_ranges != self.model.tabs()[tab_idx].buffer.last_bracket_match_ranges
        {
            let match_coll = self.model.tabs()[tab_idx]
                .buffer
                .bracket_match_decorations
                .clone();
            let decs = match_ranges
                .iter()
                .cloned()
                .map(|r| {
                    RangeDecoration::new(r)
                        .with_style(RangeDecorationStyle::Frame)
                        .with_color(palette.text_accent)
                })
                .collect();
            match_coll.set(decs, cx);
            self.model.tabs_mut()[tab_idx]
                .buffer
                .last_bracket_match_ranges = match_ranges;
        }

        let selection_changed = sel != self.model.tabs()[tab_idx].buffer.last_selection;
        let word_ranges = find_word_occurrences(&text, sel.clone());
        let srv_for_highlights = (self.trust_state == ProjectTrustState::Trusted)
            .then(|| self.server_language_for(&lang))
            .flatten()
            .filter(|srv| self.lsp.supports_document_highlights(srv));

        if let Some(srv) = srv_for_highlights {
            if selection_changed || force_colors || full_rescan {
                self.schedule_document_highlights(
                    rel_path,
                    srv,
                    text.into_owned(),
                    sel.clone(),
                    word_ranges,
                    cx,
                );
            }
        } else {
            self.model.tabs_mut()[tab_idx]
                .buffer
                .document_highlight_task = None;
            self.model.tabs_mut()[tab_idx]
                .buffer
                .last_document_highlights
                .clear();
            if force_colors
                || word_ranges
                    != self.model.tabs()[tab_idx]
                        .buffer
                        .last_word_occurrence_ranges
            {
                let word_coll = self.model.tabs()[tab_idx]
                    .buffer
                    .word_occurrence_decorations
                    .clone();
                let fill = Hsla {
                    a: 0.16,
                    ..palette.text_accent
                };
                let decs = word_ranges
                    .iter()
                    .cloned()
                    .map(|r| {
                        RangeDecoration::new(r)
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(fill)
                    })
                    .collect();
                word_coll.set(decs, cx);
                self.model.tabs_mut()[tab_idx]
                    .buffer
                    .last_word_occurrence_ranges = word_ranges;
            }
        }

        self.model.tabs_mut()[tab_idx].buffer.last_selection = sel;
    }

    fn apply_document_highlight_decorations(
        &mut self,
        rel_path: &str,
        highlights: Vec<(Range<usize>, Option<lsp_types::DocumentHighlightKind>)>,
        cx: &mut Context<Self>,
    ) {
        let palette = OxideTheme::read(cx).palette;
        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        let read_fill = Hsla {
            a: 0.16,
            ..palette.text_accent
        };
        let write_fill = Hsla {
            a: 0.24,
            ..palette.warning
        };
        let decs = highlights
            .iter()
            .map(|(r, kind)| {
                let color = if *kind == Some(lsp_types::DocumentHighlightKind::WRITE) {
                    write_fill
                } else {
                    read_fill
                };
                RangeDecoration::new(r.clone())
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(color)
            })
            .collect();
        tab.buffer.word_occurrence_decorations.set(decs, cx);
        tab.buffer.last_word_occurrence_ranges =
            highlights.iter().map(|(r, _)| r.clone()).collect();
        tab.buffer.last_document_highlights = highlights;
        cx.notify();
    }

    fn schedule_document_highlights(
        &mut self,
        rel_path: &str,
        server_lang: String,
        text: String,
        selection: Range<usize>,
        fallback_ranges: Vec<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let path = rel_path.to_string();
        let path_for_task = path.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let req = this.update(cx, |this, cx| {
                let tab = this.model.tab(&path_for_task)?;
                let (current_text, position) = {
                    let s = tab.buffer.editor_state.read(cx);
                    let rope = s.text();
                    let cur_sel = s.selected_range();
                    if cur_sel != selection {
                        return None;
                    }
                    let pos = rope.offset_to_position(cur_sel.start.min(rope.len()));
                    (s.value().to_string(), pos)
                };
                this.lsp.request_document_highlights(
                    &server_lang,
                    &path_for_task,
                    &current_text,
                    position,
                    cx,
                )
            });
            let Ok(Some(req)) = req else {
                return;
            };
            let res = req.await;
            let _updated = this.update(cx, |this, cx| {
                let Some(tab) = this.model.tab_mut(&path_for_task) else {
                    return;
                };
                tab.buffer.document_highlight_task = None;
                let rope = tab.buffer.editor_state.read(cx).text().clone();
                if rope != text {
                    return;
                }
                match res {
                    Ok(items) if !items.is_empty() => {
                        let mapped = items
                            .into_iter()
                            .filter_map(|item| {
                                let start = rope.position_to_offset(&item.range.start);
                                let end = rope.position_to_offset(&item.range.end);
                                (start < end && end <= rope.len())
                                    .then_some((start..end, item.kind))
                            })
                            .collect::<Vec<_>>();
                        if !mapped.is_empty() {
                            this.apply_document_highlight_decorations(&path_for_task, mapped, cx);
                            return;
                        }
                    }
                    _ => {}
                }
                let fallback = fallback_ranges
                    .into_iter()
                    .map(|r| (r, None))
                    .collect::<Vec<_>>();
                this.apply_document_highlight_decorations(&path_for_task, fallback, cx);
            });
        });
        if let Some(tab) = self.model.tab_mut(&path) {
            tab.buffer.document_highlight_task = Some(task);
        }
    }

    fn should_suppress_syntax_fallback(&self, tab: &EditorTab) -> bool {
        let srv_status = self
            .server_language_for(&tab.effective_language())
            .map(|srv| self.lsp.state_for(&srv).status);
        let has_lsp_diags = {
            let uri = self.lsp.file_uri(&tab.path);
            !self.lsp.diagnostics_for_uri(&uri).is_empty()
        };
        should_suppress_syntax_fallback(
            tab.binary,
            tab.truncated,
            tab.loading,
            self.trust_state == ProjectTrustState::Trusted,
            srv_status.as_ref(),
            has_lsp_diags,
        )
    }

    pub(super) fn dismiss_diagnostic_hover(&mut self, cx: &mut Context<Self>) -> bool {
        let had_pending = self.diagnostic_hover_task.take().is_some()
            || self.diagnostic_hover_range.take().is_some()
            || self.diagnostic_hover_path.take().is_some();
        let mut had_popover = false;
        if let Some(tab) = self.model.active_tab() {
            had_popover = tab.buffer.editor_state.update(cx, |s, cx| {
                let had = s.diagnostic_popover().is_some();
                s.clear_diagnostic_popover(cx);
                had
            });
        }
        had_pending || had_popover
    }

    fn point_inside_diagnostic_span(
        editor_state: &EditorState,
        byte_range: &Range<usize>,
        pos: Point<Pixels>,
    ) -> bool {
        let rope = editor_state.text();
        let start = byte_range.start.min(rope.len());
        let end = byte_range.end.min(rope.len()).max(start);
        let start_line = rope.offset_to_position(start).line as usize;
        let end_line = rope.offset_to_position(end).line as usize;
        let line_count = rope.lines_len();
        if line_count == 0 {
            return false;
        }
        for line in start_line..=end_line.min(line_count - 1) {
            let line_start = rope.line_start_offset(line);
            let line_end = rope.line_end_offset(line).max(line_start);
            let seg_start = start.max(line_start);
            let seg_end = end.min(line_end);
            if seg_start > seg_end {
                continue;
            }
            if let Some(bounds) = editor_state.range_to_bounds(&(seg_start..seg_end)) {
                let hit_right = if seg_start == seg_end {
                    bounds.right() + px(4.)
                } else {
                    bounds.right()
                };
                if pos.x >= bounds.left()
                    && pos.x < hit_right
                    && pos.y >= bounds.top()
                    && pos.y < bounds.bottom()
                {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn on_editor_mouse_move(
        &mut self,
        pos: Point<Pixels>,
        editor_bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(active_path) = self.model.active_path().map(str::to_string) else {
            self.dismiss_diagnostic_hover(cx);
            return;
        };
        let Some(tab) = self.model.tab(&active_path) else {
            self.dismiss_diagnostic_hover(cx);
            return;
        };
        if tab.loading || tab.binary || tab.view_mode == FileViewMode::Preview {
            self.dismiss_diagnostic_hover(cx);
            return;
        }

        let editor_state = tab.buffer.editor_state.clone();
        let diags = self.effective_diagnostics_for_tab(tab);

        // Outside the editor bounds or without diagnostics there is nothing to hover. When
        // no hover state is pending and no popover is open, skip the dismiss and the defer
        // entirely so routine movement over the gutter or an empty file does no extra work.
        let outside = !editor_bounds.contains(&pos) || diags.is_empty();
        if outside {
            let hover_pending = self.diagnostic_hover_task.is_some()
                || self.diagnostic_hover_range.is_some()
                || self.diagnostic_hover_path.is_some();
            let popover_open = tab
                .buffer
                .editor_state
                .read(cx)
                .diagnostic_popover()
                .is_some();
            if !hover_pending && !popover_open {
                return;
            }
        }

        let hit = if outside {
            None
        } else {
            let state_ref = editor_state.read(cx);
            let rope = state_ref.text();
            let (offset, _) = state_ref.index_for_mouse_position(pos);
            let overlapping = overlapping_diagnostics_at_offset(&diags, rope, offset);
            if overlapping.is_empty() {
                None
            } else {
                let primary = overlapping[0];
                let primary_range = diagnostic_byte_range(primary, rope);
                if Self::point_inside_diagnostic_span(state_ref, &primary_range, pos) {
                    let mut gpui_diag: gpui_kit::component::highlighter::Diagnostic =
                        primary.clone().into();
                    gpui_diag.message = format_overlapping_hover_message(&overlapping).into();
                    let entry = gpui_kit::component::highlighter::DiagnosticEntry {
                        range: primary_range.clone(),
                        diagnostic: gpui_diag,
                    };
                    Some((primary_range, entry))
                } else {
                    None
                }
            }
        };

        let Some((range, entry)) = hit else {
            self.dismiss_diagnostic_hover(cx);
            // Suppress gpui-base's immediate bubble-phase diagnostic popover on whitespace/gutter.
            let editor_for_defer = editor_state.clone();
            cx.defer(move |cx| {
                editor_for_defer.update(cx, |s, cx| s.clear_diagnostic_popover(cx));
            });
            return;
        };

        let same_target = self.diagnostic_hover_path.as_deref() == Some(active_path.as_str())
            && self.diagnostic_hover_range.as_ref() == Some(&range);
        if same_target {
            if self.diagnostic_hover_task.is_some() {
                // Still waiting for the 300ms dwell; keep gpui-base from flashing early.
                let editor_for_defer = editor_state.clone();
                cx.defer(move |cx| {
                    editor_for_defer.update(cx, |s, cx| s.clear_diagnostic_popover(cx));
                });
            }
            return;
        }

        // Moving onto a new span: clear any previous popover, suppress gpui-base's immediate
        // bubble-phase trigger, and wait DIAGNOSTIC_HOVER_DEBOUNCE_MS before presenting.
        self.diagnostic_hover_task = None;
        self.diagnostic_hover_path = Some(active_path.clone());
        self.diagnostic_hover_range = Some(range.clone());
        editor_state.update(cx, |s, cx| s.clear_diagnostic_popover(cx));
        let editor_for_defer = editor_state.clone();
        cx.defer(move |cx| {
            editor_for_defer.update(cx, |s, cx| s.clear_diagnostic_popover(cx));
        });

        let expected_path = active_path;
        let expected_range = range;
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(DIAGNOSTIC_HOVER_DEBOUNCE_MS))
                .await;
            let _updated = view.update(cx, |this, cx| {
                if this.diagnostic_hover_path.as_deref() != Some(expected_path.as_str())
                    || this.diagnostic_hover_range.as_ref() != Some(&expected_range)
                {
                    return;
                }
                this.diagnostic_hover_task = None;
                if let Some(tab) = this.model.tab(&expected_path) {
                    tab.buffer.editor_state.update(cx, |s, cx| {
                        s.present_diagnostic(entry, cx);
                    });
                }
            });
        });
        self.diagnostic_hover_task = Some(task);
    }

    pub(super) fn effective_diagnostics_for_tab(
        &self,
        tab: &EditorTab,
    ) -> Vec<lsp_types::Diagnostic> {
        let uri = self.lsp.file_uri(&tab.path);
        let lsp_diags = self.lsp.diagnostics_for_uri(&uri);
        if !lsp_diags.is_empty() || self.should_suppress_syntax_fallback(tab) {
            lsp_diags.to_vec()
        } else {
            tab.syntax_diagnostics.clone()
        }
    }

    pub(super) fn sync_tab_diagnostics(
        tab: &EditorTab,
        diags: &[lsp_types::Diagnostic],
        cx: &mut App,
    ) {
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let info = cx.theme().info;

        let (rope, normalized) = tab.buffer.editor_state.update(cx, |s, cx| {
            let rope = s.text().clone();
            let normalized = normalize_diagnostics_for_editor(diags, &rope);
            if let Some(diag_set) = s.diagnostics_mut() {
                diag_set.reset(&rope);
                for diag in &normalized {
                    let mut gpui_diag: gpui_kit::component::highlighter::Diagnostic =
                        diag.clone().into();
                    gpui_diag.message =
                        crate::diagnostics::format_hover_diagnostic_message(diag).into();
                    diag_set.push(gpui_diag);
                }
            }
            if normalized.is_empty() {
                s.clear_diagnostic_popover(cx);
            }
            (rope, normalized)
        });

        let (gutter, overview) = build_line_decorations(&normalized, &rope, |sev| match sev {
            LspSeverity::ERROR => danger,
            LspSeverity::WARNING => warning,
            _ => info,
        });
        // Diagnostics live in `GutterColumn::Icons` so they never obscure Git gutter bars
        // (`GutterColumn::Decorations`), while keeping `OverviewRulerLane::Right`.
        tab.buffer.gutter_decorations.set(Vec::new(), cx);
        *tab.buffer.diag_gutter_ranges.borrow_mut() =
            gutter.iter().map(|d| d.range().clone()).collect();
        tab.buffer.diag_gutter_icons.set_provider(
            Rc::new(git::DiagnosticsGutterProvider::from_diagnostics(
                &normalized,
                danger,
                warning,
                info,
            )),
            cx,
        );
        tab.buffer.overview_decorations.set(overview, cx);
    }

    fn schedule_syntax_diagnostics_for_open_tabs(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.model.tabs().iter().map(|t| t.path.clone()).collect();
        for path in paths {
            self.schedule_syntax_diagnostics(&path, cx);
        }
    }

    pub(super) fn schedule_syntax_diagnostics(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.should_suppress_syntax_fallback(&self.model.tabs()[idx]) {
            let had_syntax = !self.model.tabs()[idx].syntax_diagnostics.is_empty();
            self.model.tabs_mut()[idx].syntax_diagnostics.clear();
            self.model.tabs_mut()[idx].buffer._syntax_diag_task = None;
            if had_syntax {
                let diags = self.effective_diagnostics_for_tab(&self.model.tabs()[idx]);
                Self::sync_tab_diagnostics(&self.model.tabs()[idx], &diags, cx);
                cx.notify();
            }
            return;
        }

        let lang = self.model.tabs()[idx].effective_language();
        let text = self.model.tabs()[idx].editor_text(cx);
        let path_owned = rel_path.to_string();

        let task = cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SYNTAX_DIAG_DEBOUNCE_MS))
                .await;

            let lang_for_parse = lang.clone();
            let text_for_parse = text.clone();
            let diags = cx
                .background_executor()
                .spawn(async move { syntax_diagnostics_for_text(&lang_for_parse, &text_for_parse) })
                .await;

            let _updated = view.update(cx, |this, cx| {
                let Some(idx) = this.model.tabs().iter().position(|t| t.path == path_owned) else {
                    return;
                };
                if this.should_suppress_syntax_fallback(&this.model.tabs()[idx]) {
                    this.model.tabs_mut()[idx].syntax_diagnostics.clear();
                    let effective = this.effective_diagnostics_for_tab(&this.model.tabs()[idx]);
                    Self::sync_tab_diagnostics(&this.model.tabs()[idx], &effective, cx);
                    cx.notify();
                    return;
                }
                if this.model.tabs()[idx].effective_language() != lang
                    || this.model.tabs()[idx].buffer.editor_state.read(cx).value() != text
                {
                    return;
                }
                this.model.tabs_mut()[idx].syntax_diagnostics = diags;
                let effective = this.effective_diagnostics_for_tab(&this.model.tabs()[idx]);
                Self::sync_tab_diagnostics(&this.model.tabs()[idx], &effective, cx);
                cx.notify();
            });
        });

        self.model.tabs_mut()[idx].buffer._syntax_diag_task = Some(task);
    }

    pub(super) fn sync_lsp_to_tabs(&mut self, cx: &mut Context<Self>) {
        let view_weak = cx.weak_entity();
        let applier: WorkspaceEditApplier = std::sync::Arc::new(move |edit, window, cx| {
            let Some(view) = view_weak.upgrade() else {
                return Task::ready(Err("Code workbench is no longer open".to_string()));
            };
            view.update(cx, |this, cx| this.apply_workspace_edit(&edit, window, cx))
        });

        for idx in 0..self.model.tabs().len() {
            let suppress = self.should_suppress_syntax_fallback(&self.model.tabs()[idx]);
            if suppress {
                self.model.tabs_mut()[idx].syntax_diagnostics.clear();
                self.model.tabs_mut()[idx].buffer._syntax_diag_task = None;
            }
            let effective_lang = self.model.tabs()[idx].effective_language();
            let srv = self.server_language_for(&effective_lang);
            let diags = self.effective_diagnostics_for_tab(&self.model.tabs()[idx]);
            let lsp_provider = srv.as_deref().and_then(|s| {
                self.lsp
                    .provider_for(s, &self.model.tabs()[idx].path, Some(applier.clone()))
            });
            let completion_provider = (!self.model.tabs()[idx].binary).then(|| {
                Rc::new(OxideCompositeCompletionProvider::new(
                    lsp_provider.clone(),
                    effective_lang.clone(),
                    self.model.tabs()[idx].buffer.snippets.clone(),
                )) as Rc<dyn gpui_kit::component::input::CompletionProvider>
            });
            let provider = lsp_provider.map(Rc::new);

            Self::sync_tab_diagnostics(&self.model.tabs()[idx], &diags, cx);
            let inlay_hints_enabled = self.settings.inlay_hints;
            self.model.tabs()[idx]
                .buffer
                .editor_state
                .update(cx, |s, cx| {
                    let lsp_cfg = s.lsp_mut();
                    let had_semantic = lsp_cfg.semantic_tokens_provider.is_some();
                    let had_colors = lsp_cfg.document_color_provider.is_some();
                    let had_inlay_hints = lsp_cfg.inlay_hint_provider.is_some();
                    let mut want_refresh = false;
                    let want_inlay_hints = inlay_hints_enabled
                        && provider
                            .as_ref()
                            .is_some_and(|p| p.capabilities().inlay_hint_provider);
                    if had_inlay_hints && !want_inlay_hints {
                        // Reset clears cached inlay hints immediately while preserving editor
                        // completion/navigation hooks; active providers are re-attached below.
                        let completion_menu = lsp_cfg.completion_menu;
                        let completion_highlighter = lsp_cfg.completion_highlighter().clone();
                        let show_document = lsp_cfg.show_document.clone();
                        *lsp_cfg = gpui_kit::component::input::Lsp::default();
                        lsp_cfg.completion_menu = completion_menu;
                        lsp_cfg.set_completion_highlighter(completion_highlighter);
                        lsp_cfg.show_document = show_document;
                        want_refresh = true;
                    }
                    lsp_cfg.completion_provider = completion_provider;
                    if let Some(p) = provider {
                        let caps = p.capabilities();
                        let want_semantic = caps.semantic_tokens_legend.is_some()
                            && (caps.semantic_tokens_range || caps.semantic_tokens_full);
                        let want_colors = caps.document_color_provider;
                        let want_signature_help = caps.signature_help_provider;
                        want_refresh = want_refresh
                            || (!had_semantic && want_semantic)
                            || (!had_colors && want_colors)
                            || (!had_inlay_hints && want_inlay_hints);
                        lsp_cfg.hover_provider = Some(p.clone());
                        lsp_cfg.definition_provider = Some(p.clone());
                        lsp_cfg.code_action_providers = vec![p.clone()];
                        lsp_cfg.signature_help_provider =
                            want_signature_help.then(|| p.clone() as Rc<dyn SignatureHelpProvider>);
                        lsp_cfg.semantic_tokens_provider = want_semantic
                            .then(|| p.clone() as Rc<dyn DocumentRangeSemanticTokensProvider>);
                        lsp_cfg.inlay_hint_provider = want_inlay_hints.then(|| {
                            p.clone() as Rc<dyn gpui_kit::component::input::InlayHintProvider>
                        });
                        lsp_cfg.document_color_provider =
                            want_colors.then_some(p as Rc<dyn DocumentColorProvider>);
                    } else {
                        lsp_cfg.hover_provider = None;
                        lsp_cfg.definition_provider = None;
                        lsp_cfg.code_action_providers.clear();
                        lsp_cfg.signature_help_provider = None;
                        lsp_cfg.semantic_tokens_provider = None;
                        lsp_cfg.inlay_hint_provider = None;
                        lsp_cfg.document_color_provider = None;
                    }
                    if want_refresh {
                        s.refresh(cx);
                    }
                });
        }

        if let Some(active) = self.model.active_path().map(str::to_string) {
            let should_refresh = self.model.tab(&active).is_some_and(|t| {
                !t.loading && !t.binary && t.symbols_dirty && t.buffer.symbols_task.is_none()
            });
            if should_refresh {
                self.refresh_tab_symbols(&active, cx);
            }
        }
    }

    /// Requests document symbols from LSP when ready, falling back to a local tree-sitter outline
    /// whenever no language server is available, in Restricted Mode, or when LSP returns an error.
    pub(super) fn fetch_document_symbols_with_fallback(
        &self,
        rel_path: &str,
        effective_lang: &str,
        current_text: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<DocumentSymbolItem>, String>> {
        let lang_for_fallback = effective_lang.to_string();
        let text_for_fallback = current_text.to_string();
        if let Some(srv) = self.server_language_for(effective_lang)
            && self.lsp.supports_document_symbols(&srv)
        {
            let req = self
                .lsp
                .request_document_symbols(&srv, rel_path, Some(current_text), cx);
            return cx.spawn(async move |_, cx| {
                let res = req.await;
                if let Ok(ref symbols) = res
                    && !symbols.is_empty()
                {
                    return res;
                }
                let fallback = cx
                    .background_executor()
                    .spawn(async move {
                        crate::outline::extract_tree_sitter_outline(
                            &lang_for_fallback,
                            &text_for_fallback,
                        )
                    })
                    .await;
                if !fallback.is_empty() {
                    Ok(fallback)
                } else {
                    match res {
                        Ok(empty) => Ok(empty),
                        Err(err) => Err(err),
                    }
                }
            });
        }
        cx.background_executor().spawn(async move {
            Ok(crate::outline::extract_tree_sitter_outline(
                &lang_for_fallback,
                &text_for_fallback,
            ))
        })
    }

    pub(super) fn refresh_tab_symbols(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab_idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.model.tabs()[tab_idx].loading || self.model.tabs()[tab_idx].binary {
            return;
        }
        let effective_lang = self.model.tabs()[tab_idx].effective_language();
        let current_text = self.model.tabs()[tab_idx].editor_text(cx);
        let req =
            self.fetch_document_symbols_with_fallback(rel_path, &effective_lang, &current_text, cx);
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            let res = req.await;
            let _updated = this.update(cx, |this, cx| {
                if let Some(tab) = this.model.tab_mut(&path) {
                    tab.buffer.symbols_task = None;
                    if let Ok(symbols) = res {
                        tab.symbols = symbols;
                        tab.symbols_dirty = false;
                        cx.notify();
                    }
                }
            });
        });
        self.model.tabs_mut()[tab_idx].buffer.symbols_task = Some(task);
    }

    pub(super) fn refresh_tab_symbols_debounced(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab_idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _updated = this.update(cx, |this, cx| {
                if let Some(tab) = this.model.tab_mut(&path) {
                    tab.buffer.symbols_task = None;
                }
                this.refresh_tab_symbols(&path, cx);
            });
        });
        self.model.tabs_mut()[tab_idx].buffer.symbols_task = Some(task);
    }

    pub(super) fn on_open_language_popover_action(
        &mut self,
        _: &OpenLanguagePopover,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_tab()
            .is_some_and(|t| t.preview_capability.is_preview_only())
        {
            return;
        }
        self.indentation_popover_open = false;
        self.language_popover_open = true;
        self.focus_language_popover_on_next_render = true;
        self.restore_editor_focus_on_popover_close = true;
        cx.notify();
    }

    pub(super) fn on_open_indentation_popover_action(
        &mut self,
        _: &OpenIndentationPopover,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shows_editor = self.active_tab().is_some_and(|tab| {
            !tab.preview_capability.is_preview_only() && tab.view_mode != FileViewMode::Preview
        });
        if !shows_editor {
            return;
        }
        self.language_popover_open = false;
        self.indentation_popover_open = true;
        self.focus_indentation_popover_on_next_render = true;
        self.restore_editor_focus_on_popover_close = true;
        cx.notify();
    }

    pub(super) fn select_language_mode(
        &mut self,
        lang: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut opened_for_lsp = None;
        let mut old_srv_to_close = None;
        let srv_for_lang = self.server_language_for(lang);
        let active_path = self.model.active_path().map(str::to_string);
        let old_srv = active_path
            .as_deref()
            .and_then(|p| self.model.tab(p))
            .and_then(|tab| self.server_language_for(&tab.effective_language()));
        if let Some(active) = active_path
            && let Some(tab) = self.model.tab_mut(&active)
        {
            tab.syntax_diagnostics.clear();
            tab.buffer._syntax_diag_task = None;
            Self::sync_tab_diagnostics(tab, &[], cx);
            if old_srv != srv_for_lang {
                old_srv_to_close = old_srv.map(|s| (active.clone(), s));
            }
            crate::language_rules::ensure_language_rules(lang, cx);
            tab.set_language(lang);
            tab.buffer.editor_state.update(cx, |s, cx| {
                s.set_highlighter(lang.to_string(), cx);
            });
            if !tab.binary
                && !tab.loading
                && let Some(srv) = srv_for_lang
            {
                let content = tab.buffer.editor_state.read(cx).value().to_string();
                opened_for_lsp = Some((tab.path.clone(), srv, content));
            }
            self.sync_tab_visuals(&active, true, false, cx);
        }
        self.dismiss_diagnostic_hover(cx);
        if let Some((path, old_srv)) = old_srv_to_close {
            self.lsp.did_close(&path, Some(&old_srv));
            self.lsp
                .schedule_idle_stop_if_unused(Some(&old_srv), cx, |v| &mut v.lsp);
        } else if let Some(active) = self.model.active_path().map(str::to_string) {
            self.lsp.clear_diagnostics_for_path(&active);
        }
        self.language_popover_open = false;
        self.restore_editor_focus_on_popover_close = false;
        if let Some((path, srv, content)) = opened_for_lsp {
            match self.trust_state {
                ProjectTrustState::Trusted => {
                    self.lsp
                        .did_open(&path, lang, Some(&srv), content, cx, |v| &mut v.lsp);
                }
                ProjectTrustState::Undecided => {
                    let entity = cx.entity();
                    self.prompt_project_trust(entity, window, cx);
                }
                ProjectTrustState::Restricted => {}
            }
        }
        self.sync_lsp_to_tabs(cx);
        if let Some(active) = self.model.active_path().map(str::to_string) {
            self.schedule_syntax_diagnostics(&active, cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn install_language_support(&mut self, server_lang: String, cx: &mut Context<Self>) {
        if self.installing_language.is_some() {
            return;
        }
        self.installing_language = Some(server_lang.clone());
        self.install_progress = Some("Installing…".to_string());
        cx.notify();

        let lang_for_work = server_lang.clone();
        run_core(
            cx,
            move |core| core.install_language_support(&lang_for_work, |_| {}),
            move |this, result, cx| {
                this.installing_language = None;
                match result {
                    Ok(_) => {
                        this.install_progress = None;
                        this.lsp.restart_server(&server_lang, cx, |v| &mut v.lsp);
                    }
                    Err(err) => {
                        this.install_progress = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn open_workbench_with_file(
        cx: &mut gpui_kit::TestAppContext,
        rel_path: &str,
        content: &str,
    ) -> (
        gpui_kit::VisualTestContext,
        Entity<CodeWorkbenchView>,
        tempfile::TempDir,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let full_path = repo.join(rel_path);
        if let Some(parent) = full_path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(&full_path, content).expect("write file");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });

        let (handle, view) = {
            use std::future::Future as _;
            let pid = project.id;
            let ppath = project.path;
            let task = cx.update(|cx| {
                gpui_kit::open_window(
                    gpui_kit::WindowOptions {
                        window_bounds: Some(gpui_kit::WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            gpui_kit::size(px(1000.0), px(700.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| {
                        cx.new(|cx| CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx))
                    },
                )
            });
            cx.run_until_parked();
            let mut task = std::pin::pin!(task);
            match task
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            {
                std::task::Poll::Ready(res) => res.expect("open test window"),
                std::task::Poll::Pending => panic!("open_window pending"),
            }
        };
        let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
        view.update_in(&mut window, |v, win, cx| {
            v.open_file(rel_path.to_string(), true, win, cx);
        });
        window.run_until_parked();
        (window, view, temp)
    }

    #[gpui_kit::test]
    async fn bracket_color_decorations_skip_a_line_over_the_guard(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        // One JSON line longer than LONG_LINE_GUARD_BYTES, full of structural brackets:
        // the guard skips the line, so no bracket color decorations are emitted.
        let chunk = r#"{"ts":1,"msg":"hello","data":{"a":[1,2]},"ok":true},"#;
        let long_line = chunk.repeat(400);
        assert!(oxide_code::brackets::text_has_long_lines(&long_line));
        let (window, view, _temp) = open_workbench_with_file(cx, "logs/app.json", &long_line);

        view.read_with(&window, |view, cx| {
            let colors = view.active_bracket_color_ranges(cx);
            assert!(
                colors.is_empty(),
                "a guarded line must not emit bracket color decorations, got {}",
                colors.len()
            );
        });
    }

    #[gpui_kit::test]
    async fn bracket_color_decorations_still_colorize_normal_lines(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (window, view, _temp) =
            open_workbench_with_file(cx, "src/main.rs", "fn main() {\n    let a = [1, 2];\n}\n");

        view.read_with(&window, |view, cx| {
            // Three pairs — `()`, `{}` and `[]` — two decorations each.
            assert_eq!(view.active_bracket_color_ranges(cx).len(), 6);
        });
    }
}
