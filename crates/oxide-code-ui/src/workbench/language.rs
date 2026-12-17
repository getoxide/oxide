//! Language servers, Project trust, diagnostics, symbols and editor decorations.

use super::*;

const SYNTAX_DIAG_DEBOUNCE_MS: u64 = 400;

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
        cx: &mut Context<Self>,
    ) {
        let (current, cursor) = {
            let s = state.read(cx);
            (s.value().to_string(), s.cursor())
        };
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
            ..
        } = change;
        if dirty_changed {
            CoreGlobal::read(cx).core.set_editor_dirty(key, dirty);
        }
        self.lsp
            .did_change(rel_path, srv.as_deref(), current, cx, |v| &mut v.lsp);
        self.sync_tab_visuals(rel_path, true, false, cx);
        self.refresh_tab_symbols_debounced(rel_path, cx);
        self.schedule_syntax_diagnostics(rel_path, cx);
        self.schedule_dual_mode_preview(rel_path, cx);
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
        let palette = OxideTheme::read(cx).palette;
        let colorize = self.settings.bracket_pair_colorization;
        let Some(tab_idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.model.tabs()[tab_idx].loading || self.model.tabs()[tab_idx].binary {
            return;
        }
        let lang = self.model.tabs()[tab_idx].effective_language();
        let (text, sel) = {
            let state = self.model.tabs()[tab_idx].buffer.editor_state.read(cx);
            (state.value().to_string(), state.selected_range())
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

        let word_ranges = find_word_occurrences(&text, sel.clone());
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

        self.model.tabs_mut()[tab_idx].buffer.last_selection = sel;
    }

    fn should_suppress_syntax_fallback(&self, tab: &EditorTab) -> bool {
        if tab.binary || tab.truncated || tab.loading {
            return true;
        }
        if self.trust_state != ProjectTrustState::Trusted {
            return false;
        }
        if let Some(srv) = self.server_language_for(&tab.effective_language()) {
            if self.lsp.state_for(&srv).status == LanguageServerStatus::Ready {
                return true;
            }
            let uri = self.lsp.file_uri(&tab.path);
            if !self.lsp.diagnostics_for_uri(&uri).is_empty() {
                return true;
            }
        }
        false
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

    fn sync_tab_diagnostics(tab: &EditorTab, diags: &[lsp_types::Diagnostic], cx: &mut App) {
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let info = cx.theme().info;

        let rope = tab.buffer.editor_state.update(cx, |s, _| {
            let rope = s.text().clone();
            if let Some(diag_set) = s.diagnostics_mut() {
                diag_set.reset(&rope);
                for diag in diags {
                    let mut gpui_diag: gpui_kit::component::highlighter::Diagnostic =
                        diag.clone().into();
                    gpui_diag.message = format_hover_diagnostic_message(diag).into();
                    diag_set.push(gpui_diag);
                }
            }
            rope
        });

        let (gutter, overview) = build_line_decorations(diags, &rope, |sev| match sev {
            LspSeverity::ERROR => danger,
            LspSeverity::WARNING => warning,
            _ => info,
        });
        tab.buffer.gutter_decorations.set(gutter, cx);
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
            self.model.tabs()[idx]
                .buffer
                .editor_state
                .update(cx, |s, cx| {
                    let lsp_cfg = s.lsp_mut();
                    let had_semantic = lsp_cfg.semantic_tokens_provider.is_some();
                    let had_colors = lsp_cfg.document_color_provider.is_some();
                    let mut want_refresh = false;
                    lsp_cfg.completion_provider = completion_provider;
                    if let Some(p) = provider {
                        let caps = p.capabilities();
                        let want_semantic = caps.semantic_tokens_legend.is_some()
                            && (caps.semantic_tokens_range || caps.semantic_tokens_full);
                        let want_colors = caps.document_color_provider;
                        want_refresh =
                            (!had_semantic && want_semantic) || (!had_colors && want_colors);
                        lsp_cfg.hover_provider = Some(p.clone());
                        lsp_cfg.definition_provider = Some(p.clone());
                        lsp_cfg.code_action_providers = vec![p.clone()];
                        lsp_cfg.semantic_tokens_provider = want_semantic
                            .then(|| p.clone() as Rc<dyn DocumentRangeSemanticTokensProvider>);
                        lsp_cfg.document_color_provider =
                            want_colors.then_some(p as Rc<dyn DocumentColorProvider>);
                    } else {
                        lsp_cfg.hover_provider = None;
                        lsp_cfg.definition_provider = None;
                        lsp_cfg.code_action_providers.clear();
                        lsp_cfg.semantic_tokens_provider = None;
                        lsp_cfg.document_color_provider = None;
                    }
                    if want_refresh {
                        s.refresh(cx);
                    }
                });
        }

        if let Some(active) = self.model.active_path().map(str::to_string) {
            let should_refresh = self.model.tab(&active).is_some_and(|t| {
                !t.loading
                    && !t.binary
                    && (t.symbols_dirty || t.symbols.is_empty())
                    && t.buffer.symbols_task.is_none()
                    && self
                        .server_language_for(&t.effective_language())
                        .is_some_and(|s| self.lsp.supports_document_symbols(&s))
            });
            if should_refresh {
                self.refresh_tab_symbols(&active, cx);
            }
        }
    }

    pub(super) fn refresh_tab_symbols(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab_idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        if self.model.tabs()[tab_idx].loading || self.model.tabs()[tab_idx].binary {
            return;
        }
        let effective_lang = self.model.tabs()[tab_idx].effective_language();
        let Some(srv) = self.server_language_for(&effective_lang) else {
            return;
        };
        if !self.lsp.supports_document_symbols(&srv) {
            return;
        }
        let current_text = self.model.tabs()[tab_idx].editor_text(cx);
        let req = self
            .lsp
            .request_document_symbols(&srv, rel_path, Some(&current_text), cx);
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

    fn refresh_tab_symbols_debounced(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab_idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        let effective_lang = self.model.tabs()[tab_idx].effective_language();
        let Some(srv) = self.server_language_for(&effective_lang) else {
            return;
        };
        if !self.lsp.supports_document_symbols(&srv) {
            return;
        }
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
        let srv_for_lang = self.server_language_for(lang);
        if let Some(active) = self.model.active_path().map(str::to_string)
            && let Some(tab) = self.model.tab_mut(&active)
        {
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
