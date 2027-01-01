//! Opening, saving, closing and watching the files behind the tabs.

use std::collections::BTreeMap;

use super::*;

impl CodeWorkbenchView {
    fn session_context_key(&self) -> Option<String> {
        if let Some(pid) = self.project_id {
            Some(pid.to_string())
        } else {
            self.ssh_host
                .as_ref()
                .map(|ssh| format!("ssh:{}", ssh.connection_key))
        }
    }

    fn capture_tab_state(&self, tab: &EditorTab, cx: &App) -> model::PersistedTabState {
        let ed = tab.buffer.editor_state.read(cx);
        let pos = ed.cursor_position();
        let scroll = ed.scroll_offset();
        model::PersistedTabState {
            line: pos.line,
            col: pos.character,
            scroll_x: f32::from(scroll.x),
            scroll_y: f32::from(scroll.y),
        }
    }

    fn capture_all_tab_states(&self, cx: &App) -> BTreeMap<String, model::PersistedTabState> {
        let mut states = BTreeMap::new();
        for tab in self.model.tabs() {
            if !tab.loading && tab.has_text_buffer() {
                states.insert(tab.path.clone(), self.capture_tab_state(tab, cx));
            }
        }
        states
    }

    pub(super) fn persist_open_tabs(&self, cx: &App) {
        let Some(context) = self.session_context_key() else {
            return;
        };
        let storage = &CoreGlobal::read(cx).storage;
        if !preferences::restore_session(storage) {
            return;
        }
        let key = keys::code_tabs(&context);
        let snapshot = self.model.snapshot_session(self.capture_all_tab_states(cx));
        if snapshot.tabs.is_empty() {
            storage.remove(&key);
        } else {
            storage.write(&key, &snapshot);
        }
    }

    /// Persists the current Code workspace tabs, editor groups, divider ratio, and per-tab
    /// cursor/scroll positions when Session restore is enabled.
    pub fn persist_session(&self, cx: &App) {
        self.persist_open_tabs(cx);
    }

    /// Reopens persisted Code tabs, active tab, side-by-side editor groups, divider ratio,
    /// and per-tab cursor/scroll positions when Session restore is enabled. Missing files on
    /// disk are skipped without setting an error.
    pub fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(context) = self.session_context_key() else {
            return false;
        };
        let storage = CoreGlobal::read(cx).storage.clone();
        if !preferences::restore_session(&storage) {
            return false;
        }
        let Some(session) = Self::saved_code_session(&storage, &context) else {
            return false;
        };
        let paths = session.all_paths();
        if paths.is_empty() {
            return false;
        }
        for (path, state) in &session.tab_states {
            self.model.queue_restore_state(path.clone(), *state);
        }
        for path in &paths {
            self.model.mark_restoring(path);
            self.open_file_inner(path.clone(), true, None, window, cx);
        }
        self.model.apply_restored_layout(&session);
        self.persist_open_tabs(cx);
        cx.notify();
        true
    }

    pub fn open_file(
        &mut self,
        rel_path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_inner(rel_path, pin, None, window, cx);
    }

    fn open_file_inner(
        &mut self,
        rel_path: String,
        pin: bool,
        insert_target: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev_active = self.model.active_path().map(str::to_string);
        if self.model.activate_existing(&rel_path, pin) {
            if prev_active.as_deref() != Some(rel_path.as_str())
                && self.settings.auto_save == AutoSaveOption::OnFocusChange
                && let Some(prev) = prev_active
            {
                self.auto_save_path(&prev, window, cx);
            }
            let (is_preview, needs_symbols) = self.active_tab().map_or((false, false), |tab| {
                (
                    tab.view_mode == FileViewMode::Preview,
                    tab.symbols_dirty || tab.symbols.is_empty(),
                )
            });
            self.save_error = None;
            if is_preview {
                self.focus_handle.focus(window, cx);
            }
            if needs_symbols {
                self.refresh_tab_symbols(&rel_path, cx);
            }
            cx.notify();
            return;
        }
        if self.settings.auto_save == AutoSaveOption::OnFocusChange
            && let Some(prev) = prev_active
        {
            self.auto_save_path(&prev, window, cx);
        }

        let lang = editor_language(&rel_path).to_string();
        crate::language_rules::ensure_language_rules(&lang, cx);
        let editor_state = self.create_editor_state(&lang, window, cx);
        let (
            bracket_match_decorations,
            bracket_color_decorations,
            word_occurrence_decorations,
            gutter_decorations,
            overview_decorations,
            git_gutter_decorations,
            git_overview_decorations,
            diag_gutter_icons,
        ) = editor_state.update(cx, |s, cx| {
            (
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_decorations_collection(Vec::new(), cx),
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_gutter_decorations_collection(Vec::new(), cx),
                s.create_overview_ruler_decorations_collection(Vec::new(), cx),
                s.create_gutter_decorations_collection(Vec::new(), cx),
                s.create_overview_ruler_decorations_collection(Vec::new(), cx),
                s.create_line_decorations_collection(
                    Rc::new(git::DiagnosticsGutterProvider::empty()),
                    cx,
                ),
            )
        });
        let path_for_sub = rel_path.clone();
        let sub = cx.subscribe_in(
            &editor_state,
            window,
            move |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.on_editor_changed(&path_for_sub, state, window, cx);
                }
                InputEvent::Blur if this.settings.auto_save == AutoSaveOption::OnFocusChange => {
                    this.auto_save_path(&path_for_sub, window, cx);
                }
                _ => {}
            },
        );
        let path_for_obs = rel_path.clone();
        let observe_sub = cx.observe_in(&editor_state, window, move |this, state, window, cx| {
            let sel = state.read(cx).selected_range();
            // The selection and guard state are read before `sync_tab_visuals` moves
            // `last_selection` forward, so the whitespace push below can tell a real change from
            // a cursor move within one whitespace state.
            let (changed, has_symbols, prev_has_selection, has_long_lines) = this
                .model
                .tab(&path_for_obs)
                .map(|t| {
                    (
                        !t.loading && t.buffer.last_selection != sel,
                        !t.symbols.is_empty(),
                        !t.buffer.last_selection.is_empty(),
                        t.has_long_lines,
                    )
                })
                .unwrap_or((false, false, false, false));
            if changed {
                this.sync_tab_visuals(&path_for_obs, false, false, cx);
                // `RenderWhitespaceOption::Selection` follows the editor's selection, so keep the
                // tab's whitespace state in step when the selection changes. The helper encodes the
                // long-line guard too: a guarded tab stays whitespace-off whatever the selection.
                // `set_show_whitespaces` notifies the editor on every call, so only push it when
                // the resolved boolean actually changed.
                if this.settings.render_whitespace == RenderWhitespaceOption::Selection {
                    let prev_show = model::effective_show_whitespaces(
                        RenderWhitespaceOption::Selection,
                        prev_has_selection,
                        has_long_lines,
                    );
                    let show = model::effective_show_whitespaces(
                        RenderWhitespaceOption::Selection,
                        !sel.is_empty(),
                        has_long_lines,
                    );
                    if show != prev_show {
                        state.update(cx, |s, cx| {
                            s.set_show_whitespaces(show, window, cx);
                        });
                    }
                }
                if has_symbols {
                    cx.notify();
                }
            }
        });

        let buffer = TabBuffer {
            code_middle_scroll: None,
            code_middle_scroll_tick: false,
            editor_state,
            gutter_decorations,
            overview_decorations,
            git_gutter_decorations,
            git_overview_decorations,
            diag_gutter_icons,
            diag_gutter_ranges: RefCell::new(Vec::new()),
            _syntax_diag_task: None,
            snippets: SnippetRegistry::default(),
            snippet_session: None,
            cursor_history: SelectionHistory::new(64),
            expand_history: SelectionHistory::new(64),
            bracket_match_decorations,
            bracket_color_decorations,
            word_occurrence_decorations,
            last_selection: 0..0,
            cached_bracket_pairs: Vec::new(),
            last_bracket_match_ranges: Vec::new(),
            last_word_occurrence_ranges: Vec::new(),
            last_document_highlights: Vec::new(),
            document_highlight_task: None,
            symbols_task: None,
            git_hunks_task: None,
            _sub: sub,
            _observe_sub: observe_sub,
        };
        let mut new_tab = EditorTab::new(&rel_path, pin, buffer);
        new_tab.insert_spaces = self.settings.insert_spaces;
        new_tab.tab_size = self.settings.tab_size;
        new_tab.git_status = self.git_statuses.get(&rel_path).copied();
        let capability = new_tab.preview_capability;
        let view_mode = new_tab.view_mode;

        if let Some((target_group, target_index)) = insert_target {
            self.model
                .insert_at(new_tab, pin, target_group, target_index);
        } else if let Some(removed) = self.model.insert(new_tab, pin) {
            let srv = self.server_language_for(&removed.effective_language());
            self.lsp.did_close(&removed.path, srv.as_deref());
            self.lsp
                .schedule_idle_stop_if_unused(srv.as_deref(), cx, |v| &mut v.lsp);
        }

        self.save_error = None;
        if view_mode == FileViewMode::Preview {
            self.focus_handle.focus(window, cx);
        }
        self.persist_open_tabs(cx);
        self.rewatch_open_tabs(cx);
        cx.notify();

        if let Some(format) = capability.image_format() {
            self.load_raster_file(rel_path, format, cx);
            return;
        }

        let source = self.source();
        let path_for_work = rel_path.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| source.read_file(&core, &path_for_work),
            move |this, result, cx| {
                let Some(tab) = this.model.tab_mut(&rel_path) else {
                    return;
                };
                tab.loading = false;
                match result {
                    Ok(fc) => {
                        tab.load(&fc);
                        if !fc.binary {
                            if this.settings.detect_indentation {
                                tab.detect_and_apply_indentation(
                                    this.settings.insert_spaces,
                                    this.settings.tab_size,
                                );
                            } else {
                                tab.insert_spaces = this.settings.insert_spaces;
                                tab.tab_size = this.settings.tab_size;
                                tab.indentation_detected = false;
                            }
                        }
                        // Snapshot the guard state and the settings that drive the wrap/whitespace
                        // options so the editor update below can apply them without borrowing the
                        // tab (or `self`) across the window update.
                        let has_long_lines = tab.has_long_lines;
                        let word_wrap = this.settings.word_wrap;
                        let render_whitespace = this.settings.render_whitespace;
                        let detected_tab_size = TabSize {
                            tab_size: usize::from(tab.tab_size),
                            hard_tabs: !tab.insert_spaces,
                        };
                        tab.set_preview_content(fc.content.clone());
                        let is_preview = tab.view_mode == FileViewMode::Preview;
                        let editor_state = tab.buffer.editor_state.clone();
                        let content_for_editor = fc.content.clone();
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        let pending = this.model.take_pending_jump(&rel_path);
                        let restore_state = this.model.take_restore_state(&rel_path);
                        let _ = this.model.take_restoring(&rel_path);
                        let should_focus_editor = !fc.binary
                            && !fc.truncated
                            && !is_preview
                            && this.model.active_path() == Some(rel_path.as_str());
                        let workbench_focus_handle = this.focus_handle.clone();
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            let focus_in_workbench =
                                should_focus_editor && workbench_focus_handle.is_focused(window);
                            editor_state.update(cx, |s, cx| {
                                s.set_tab_size(detected_tab_size, cx);
                                // Apply the long-line-guard-aware wrap/whitespace options before the
                                // content lands, so a 900KB single line is never laid out unwrapped
                                // even for one frame.
                                s.set_soft_wrap(
                                    model::effective_soft_wrap(word_wrap, has_long_lines),
                                    window,
                                    cx,
                                );
                                s.set_show_whitespaces(
                                    model::effective_show_whitespaces(
                                        render_whitespace,
                                        false,
                                        has_long_lines,
                                    ),
                                    window,
                                    cx,
                                );
                                s.set_value(content_for_editor, window, cx);
                                if let Some(jump) = pending {
                                    let pos = EditorPosition::new(jump.line, jump.col);
                                    s.unfold_at(pos, cx);
                                    s.set_cursor_position(pos, window, cx);
                                    s.focus(window, cx);
                                } else if let Some(state) = restore_state {
                                    let line_count = s.text().lines_len();
                                    let line = state.line.min(line_count.saturating_sub(1) as u32);
                                    let line_len = s.text().line_len(line as usize) as u32;
                                    let pos = EditorPosition::new(line, state.col.min(line_len));
                                    s.set_cursor_position(pos, window, cx);
                                    s.set_scroll_offset(
                                        point(px(state.scroll_x), px(state.scroll_y)),
                                        cx,
                                    );
                                    if focus_in_workbench {
                                        s.focus(window, cx);
                                    }
                                } else if focus_in_workbench {
                                    s.focus(window, cx);
                                }
                            });
                        });
                        this.sync_tab_visuals(&rel_path, true, true, cx);
                        this.refresh_tab_git(&rel_path, cx);
                        if !fc.binary {
                            this.trust_state = match this.project_id {
                                Some(pid) => CoreGlobal::read(cx)
                                    .core
                                    .project_trust_state(pid)
                                    .unwrap_or(this.trust_state),
                                None => ProjectTrustState::Restricted,
                            };
                            if srv.is_some() {
                                match this.trust_state {
                                    ProjectTrustState::Trusted => {
                                        this.lsp.did_open(
                                            &rel_path,
                                            &effective_lang,
                                            srv.as_deref(),
                                            fc.content,
                                            cx,
                                            |v| &mut v.lsp,
                                        );
                                        this.sync_lsp_to_tabs(cx);
                                    }
                                    ProjectTrustState::Undecided => {
                                        let entity = cx.entity();
                                        let _prompted =
                                            window_handle.update(cx, |_, window, cx| {
                                                this.prompt_project_trust(entity, window, cx);
                                            });
                                    }
                                    ProjectTrustState::Restricted => {}
                                }
                            }
                            this.sync_lsp_to_tabs(cx);
                            this.schedule_syntax_diagnostics(&rel_path, cx);
                        }
                    }
                    Err(err) => {
                        let was_restoring = this.model.take_restoring(&rel_path);
                        this.model.take_restore_state(&rel_path);
                        if was_restoring && err.is_not_found() {
                            this.model.remove(&rel_path);
                            this.persist_open_tabs(cx);
                            this.rewatch_open_tabs(cx);
                        } else {
                            this.save_error = Some(err.to_string());
                        }
                    }
                }
                this.reconcile_markdown_images(&rel_path, cx);
                this.reconcile_mermaid_diagrams(&rel_path, cx);
                this.refresh_vector_preview(&rel_path, cx);
                cx.notify();
            },
        )
        .detach();
    }

    fn load_raster_file(&mut self, rel_path: String, format: ImageFormat, cx: &mut Context<Self>) {
        let source = self.source();
        let path_for_work = rel_path.clone();
        run_core(
            cx,
            move |core| {
                let read = source.read_binary_file(&core, &path_for_work);
                match read {
                    Ok(BinaryFileRead::Loaded(content)) => {
                        let size = content.size();
                        let bytes = content.into_bytes();
                        let fingerprint = crate::preview_state::bytes_fingerprint(&bytes);
                        decode_raster_image(format, bytes)
                            .map(|(image, natural_size)| {
                                (
                                    RasterLoad::Loaded {
                                        image,
                                        natural_size,
                                        size,
                                    },
                                    Some(fingerprint),
                                )
                            })
                            .map_err(RasterPreviewError::Decode)
                    }
                    Ok(BinaryFileRead::TooLarge { size, limit }) => {
                        Ok((RasterLoad::TooLarge { size, limit }, None))
                    }
                    Err(error) => Err(RasterPreviewError::Read(error.to_string())),
                }
            },
            move |this, result, cx| {
                let Some(tab) = this.model.tab_mut(&rel_path) else {
                    return;
                };
                tab.loading = false;
                tab.binary = true;
                tab.preview_state.raster_error = None;
                tab.preview_state.image_inspection = None;
                match result {
                    Ok((
                        RasterLoad::Loaded {
                            image,
                            natural_size,
                            size,
                        },
                        fingerprint,
                    )) => {
                        tab.size = size;
                        tab.content_fingerprint = fingerprint;
                        tab.deleted_on_disk = false;
                        tab.preview_state.image_inspection =
                            Some(cx.new(|cx| {
                                ImageInspectionState::new("image", image, natural_size, cx)
                            }));
                    }
                    Ok((RasterLoad::TooLarge { size, limit }, _)) => {
                        tab.size = size;
                        tab.content_fingerprint = None;
                        tab.preview_state.raster_error =
                            Some(RasterPreviewError::TooLarge { size, limit });
                    }
                    Err(error) => {
                        tab.content_fingerprint = None;
                        tab.preview_state.raster_error = Some(error);
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab().is_none_or(|tab| !tab.has_text_buffer()) {
            return;
        }
        let Some(active) = self.model.active_path().map(str::to_string) else {
            return;
        };
        self.save_file(&active, false, window, cx);
    }

    pub fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for path in self.model.paths_to_save() {
            self.save_file(&path, false, window, cx);
        }
    }

    pub(super) fn auto_save_path(
        &mut self,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.can_auto_save(rel_path) {
            self.save_file(rel_path, false, window, cx);
        }
    }

    pub(super) fn schedule_auto_save(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        if self.settings.auto_save != AutoSaveOption::AfterDelay {
            return;
        }
        let Some(tab) = self.model.tab(rel_path) else {
            return;
        };
        if !tab.dirty
            || tab.loading
            || tab.binary
            || tab.truncated
            || tab.externally_modified
            || tab.deleted_on_disk
            || !tab.has_text_buffer()
        {
            return;
        }
        let delay = Duration::from_millis(u64::from(self.settings.auto_save_delay_ms));
        let path_owned = rel_path.to_string();
        let path_for_task = path_owned.clone();
        let window_handle = self.window_handle.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            // Through the window first: updating it from inside the view would update the view twice.
            let Some(handle) = window_handle.get() else {
                return;
            };
            let _updated = handle.update(cx, |_, window, cx| {
                let _updated = this.update(cx, |this, cx| {
                    this.autosave_tasks.remove(&path_for_task);
                    if this.settings.auto_save == AutoSaveOption::AfterDelay {
                        this.auto_save_path(&path_for_task, window, cx);
                    }
                });
            });
        });
        self.autosave_tasks.insert(path_owned, task);
    }

    fn apply_hygiene_before_write(
        &mut self,
        current: String,
        line_ending: LineEnding,
        editor_state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let Some(cleaned) = apply_save_hygiene(
            &current,
            self.settings.trim_trailing_whitespace,
            self.settings.insert_final_newline,
            line_ending,
        ) else {
            return current;
        };
        let utf16_len = current.encode_utf16().count();
        editor_state.update(cx, |s, cx| {
            if s.value() == current {
                let prev_pos = s.cursor_position();
                s.begin_undo_group();
                s.replace_text_in_range(Some(0..utf16_len), &cleaned, window, cx);
                let line_count = s.text().lines_len();
                let line = prev_pos.line.min(line_count.saturating_sub(1) as u32);
                let line_len = s.text().line_len(line as usize) as u32;
                s.set_cursor_position(
                    EditorPosition::new(line, prev_pos.character.min(line_len)),
                    window,
                    cx,
                );
                s.end_undo_group();
            }
        });
        cleaned
    }

    pub(super) fn save_file(
        &mut self,
        rel_path: &str,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.model.tab(rel_path) else {
            return;
        };
        if tab.binary || tab.truncated || (!tab.dirty && !tab.deleted_on_disk) {
            if close_after_save {
                self.force_close_tab(rel_path, cx);
            }
            return;
        }
        let recreate = tab.deleted_on_disk;
        let expected = if recreate {
            String::new()
        } else {
            tab.saved_content.clone()
        };
        let current = tab.editor_text(cx);
        let editor_state = tab.buffer.editor_state.clone();
        let line_ending = tab.line_ending;
        let tab_size = u32::from(tab.tab_size);
        let insert_spaces = tab.insert_spaces;
        let srv = self.server_language_for(&tab.effective_language());

        if self.settings.format_on_save
            && let Some(srv) = srv
            && let Some(task) = self.lsp.format_document(
                &srv,
                rel_path,
                &current,
                FormatOptions {
                    tab_size,
                    insert_spaces,
                },
                Duration::from_secs(3),
                cx,
            )
        {
            let path_owned = rel_path.to_string();
            cx.spawn_in(window, async move |this, cx| {
                let result = task.await;
                let _updated = this.update_in(cx, |this, window, cx| {
                    if let Ok(edits) = result
                        && !edits.is_empty()
                        && editor_state.read(cx).value() == current
                        && let Ok(byte_edits) =
                            workspace_edit::resolve_text_edits_to_byte_ranges(&current, &edits)
                        && !byte_edits.is_empty()
                    {
                        editor_state.update(cx, |s, cx| {
                            s.replace_ranges(byte_edits, window, cx);
                        });
                    }
                    let latest = editor_state.read(cx).value().to_string();
                    let latest = this.apply_hygiene_before_write(
                        latest,
                        line_ending,
                        &editor_state,
                        window,
                        cx,
                    );
                    this.write_file_to_disk(
                        &path_owned,
                        expected,
                        latest,
                        recreate,
                        close_after_save,
                        cx,
                    );
                });
            })
            .detach();
            return;
        }

        let current =
            self.apply_hygiene_before_write(current, line_ending, &editor_state, window, cx);
        self.write_file_to_disk(rel_path, expected, current, recreate, close_after_save, cx);
    }

    fn write_file_to_disk(
        &mut self,
        rel_path: &str,
        expected: String,
        current: String,
        recreate: bool,
        close_after_save: bool,
        cx: &mut Context<Self>,
    ) {
        let source = self.source();
        let path_owned = rel_path.to_string();
        let path_for_work = path_owned.clone();
        let current_for_work = current.clone();

        run_core(
            cx,
            move |core| {
                if recreate {
                    source.create_file(&core, &path_for_work)?;
                }
                source.write_file(&core, &path_for_work, &expected, &current_for_work)
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    let key = this.dirty_key(&path_owned);
                    CoreGlobal::read(cx).core.set_editor_dirty(key, false);
                    if let Some(tab) = this.model.tab_mut(&path_owned) {
                        let now_value = tab.editor_text(cx);
                        tab.mark_saved(&current, &now_value);
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        this.lsp.did_save(&path_owned, srv.as_deref(), &current);
                    }
                    this.save_error = None;
                    this.refresh_tab_git(&path_owned, cx);
                    if close_after_save {
                        this.force_close_tab(&path_owned, cx);
                    }
                    cx.notify();
                }
                Err(err) => {
                    this.save_error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn request_close_tab(
        &mut self,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_dirty = self.model.tab(rel_path).is_some_and(|t| t.dirty);
        if !is_dirty {
            self.force_close_tab(rel_path, cx);
            return;
        }

        let entity = cx.entity();
        let path_for_save = rel_path.to_string();
        let path_for_discard = rel_path.to_string();
        let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path).to_string();

        let dialog_id = Rc::new(Cell::new(None));
        let dialog_id_build = Rc::clone(&dialog_id);
        let entity_ok = entity.clone();
        let path_for_ok = path_for_save.clone();
        let opened_id = window.open_alert_dialog(cx, move |dialog, _, _| {
            let es = entity.clone();
            let ed = entity.clone();
            let eok = entity_ok.clone();
            let ps = path_for_save.clone();
            let pok = path_for_ok.clone();
            let pd = path_for_discard.clone();
            let id_cancel = Rc::clone(&dialog_id_build);
            let id_discard = Rc::clone(&dialog_id_build);
            let id_save = Rc::clone(&dialog_id_build);
            dialog
                .title("Unsaved changes")
                .description(format!(
                    "\"{file_name}\" has unsaved changes. Save before closing?"
                ))
                .on_ok(move |_, window, cx| {
                    eok.update(cx, |this, cx| {
                        this.save_file(&pok, true, window, cx);
                    });
                    true
                })
                .footer(
                    h_flex()
                        .gap(px(8.0))
                        .justify_end()
                        .child(
                            Button::new("tab-close-cancel")
                                .ghost()
                                .label("Cancel")
                                .on_click(move |_, window, cx| {
                                    close_dialog_slot(&id_cancel, window, cx);
                                }),
                        )
                        .child(
                            Button::new("tab-close-discard")
                                .danger()
                                .label("Discard")
                                .on_click(move |_, window, cx| {
                                    ed.update(cx, |this, cx| this.force_close_tab(&pd, cx));
                                    close_dialog_slot(&id_discard, window, cx);
                                }),
                        )
                        .child(
                            Button::new("tab-close-save")
                                .primary()
                                .label("Save & Close")
                                .on_click(move |_, window, cx| {
                                    es.update(cx, |this, cx| {
                                        this.save_file(&ps, true, window, cx);
                                    });
                                    close_dialog_slot(&id_save, window, cx);
                                }),
                        ),
                )
        });
        dialog_id.set(Some(opened_id));
    }

    fn record_closed_tab(&mut self, group: usize, rel_path: &str, cx: &App) {
        let Some(tab) = self.model.tab(rel_path) else {
            return;
        };
        let index = self
            .model
            .group_tab_index(group, rel_path)
            .unwrap_or_else(|| self.model.group_tabs(group).len());
        let state =
            (!tab.loading && tab.has_text_buffer()).then(|| self.capture_tab_state(tab, cx));
        let unpinned = tab.unpinned;
        self.model.push_closed_tab(model::ClosedTabEntry {
            path: rel_path.to_string(),
            group,
            index,
            unpinned,
            state,
        });
    }

    fn force_close_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        self.autosave_tasks.remove(rel_path);
        if self.diagnostic_hover_path.as_deref() == Some(rel_path) {
            self.dismiss_diagnostic_hover(cx);
        }
        let close_group = (0..self.model.group_count())
            .find(|&g| self.model.group_tab_index(g, rel_path).is_some())
            .unwrap_or_else(|| self.model.active_group_index());
        self.record_closed_tab(close_group, rel_path, cx);
        let Some(removed) = self.model.remove(rel_path) else {
            return;
        };
        for diagram in removed.preview_state.mermaid_diagrams.values() {
            diagram.release_textures(cx);
        }
        let key = self.dirty_key(rel_path);
        CoreGlobal::read(cx).core.set_editor_dirty(key, false);
        let srv = self.server_language_for(&removed.effective_language());
        self.lsp.did_close(rel_path, srv.as_deref());
        self.lsp
            .schedule_idle_stop_if_unused(srv.as_deref(), cx, |v| &mut v.lsp);
        self.persist_open_tabs(cx);
        self.rewatch_open_tabs(cx);
        cx.notify();
    }

    /// Reopens the most recently closed file tab in LIFO order, restoring its previous editor
    /// group, tab index, and cursor/scroll position.
    pub fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(entry) = self.model.pop_closed_tab() else {
            return false;
        };
        if self.model.tab(&entry.path).is_some() {
            let target_group = entry.group.min(self.model.group_count().saturating_sub(1));
            if !self.model.activate_in_group(target_group, &entry.path) {
                self.model.set_active_group(target_group);
                self.model.activate_existing(&entry.path, !entry.unpinned);
            }
            if let Some(state) = entry.state {
                self.model.queue_restore_state(entry.path.clone(), state);
            }
            self.save_error = None;
            self.persist_open_tabs(cx);
            cx.notify();
            return true;
        }
        if let Some(state) = entry.state {
            self.model.queue_restore_state(entry.path.clone(), state);
        }
        let target_group = entry.group.min(self.model.group_count().saturating_sub(1));
        self.open_file_inner(
            entry.path,
            !entry.unpinned,
            Some((target_group, entry.index)),
            window,
            cx,
        );
        true
    }

    pub(super) fn rewatch_open_tabs(&mut self, cx: &mut Context<Self>) {
        self.watch_generation += 1;
        let dirs = self.model.watched_folders();
        if dirs.is_empty() {
            self.watcher = None;
            return;
        }
        let generation = self.watch_generation;
        let source = self.source();
        run_core(
            cx,
            move |core| source.watch_folders(&core, &dirs),
            move |this, result, _| {
                if this.watch_generation == generation {
                    this.watcher = result.ok().flatten();
                }
            },
        )
        .detach();
    }

    pub(super) fn check_open_tabs_on_disk(&mut self, cx: &mut Context<Self>) {
        let tabs_to_check = self.model.tabs_to_check();
        let raster_tabs = self.model.raster_tabs_to_check();
        self.refresh_changed_markdown_images(cx);
        if tabs_to_check.is_empty() && raster_tabs.is_empty() {
            return;
        }
        self.disk_check_generation += 1;
        let generation = self.disk_check_generation;
        self.disk_check_in_flight = true;
        let source = self.source();
        run_core(
            cx,
            move |core| {
                let mut text_updates = Vec::with_capacity(tabs_to_check.len());
                for (path, saved_content) in tabs_to_check {
                    match source.read_file(&core, &path) {
                        Ok(fc) => {
                            let modified = !fc.binary && fc.content != saved_content;
                            let outcome = if modified {
                                model::DiskCheckOutcome::Modified
                            } else {
                                model::DiskCheckOutcome::Unchanged
                            };
                            text_updates.push((path, saved_content, outcome, Some(fc)));
                        }
                        Err(err) if err.is_not_found() => {
                            text_updates.push((
                                path,
                                saved_content,
                                model::DiskCheckOutcome::Deleted,
                                None,
                            ));
                        }
                        Err(_) => {}
                    }
                }
                let mut raster_updates = Vec::new();
                for (path, prev_fp) in raster_tabs {
                    let Some(format) =
                        crate::preview::preview_capability(&path, None).image_format()
                    else {
                        continue;
                    };
                    match source.read_binary_file(&core, &path) {
                        Ok(BinaryFileRead::Loaded(content)) => {
                            let size = content.size();
                            let bytes = content.into_bytes();
                            let new_fp = crate::preview_state::bytes_fingerprint(&bytes);
                            if prev_fp != Some(new_fp) {
                                let decoded = decode_raster_image(format, bytes)
                                    .map(|(image, natural_size)| {
                                        (
                                            RasterLoad::Loaded {
                                                image,
                                                natural_size,
                                                size,
                                            },
                                            Some(new_fp),
                                        )
                                    })
                                    .map_err(RasterPreviewError::Decode);
                                raster_updates.push((path, Ok(decoded)));
                            }
                        }
                        Ok(BinaryFileRead::TooLarge { size, limit }) => {
                            raster_updates
                                .push((path, Ok(Ok((RasterLoad::TooLarge { size, limit }, None)))));
                        }
                        Err(err) if err.is_not_found() => {
                            raster_updates.push((path, Err(())));
                        }
                        Err(_) => {}
                    }
                }
                Ok::<_, oxide_core::Error>((text_updates, raster_updates))
            },
            move |this, result, cx| {
                if this.disk_check_generation != generation {
                    return;
                }
                this.disk_check_in_flight = false;
                let Ok((text_updates, raster_updates)) = result else {
                    return;
                };
                let mut changed = false;
                for (path, checked_saved, outcome, file_content) in text_updates {
                    match this.model.apply_disk_check(&path, &checked_saved, outcome) {
                        model::DiskReloadAction::SilentReload => {
                            if let Some(fc) = file_content {
                                this.apply_reloaded_file(&path, fc, cx);
                                changed = true;
                            }
                        }
                        model::DiskReloadAction::NotifyOnly => {
                            changed = true;
                        }
                        model::DiskReloadAction::None => {}
                    }
                }
                for (path, update) in raster_updates {
                    let Some(tab) = this.model.tab_mut(&path) else {
                        continue;
                    };
                    match update {
                        Err(()) => {
                            if !tab.deleted_on_disk {
                                tab.deleted_on_disk = true;
                                changed = true;
                            }
                        }
                        Ok(Ok((
                            RasterLoad::Loaded {
                                image,
                                natural_size,
                                size,
                            },
                            fingerprint,
                        ))) => {
                            tab.deleted_on_disk = false;
                            tab.size = size;
                            tab.content_fingerprint = fingerprint;
                            tab.preview_state.raster_error = None;
                            if let Some(inspection) = &tab.preview_state.image_inspection {
                                inspection.update(cx, |inspection, cx| {
                                    inspection.set_image(image, natural_size, cx);
                                });
                            } else {
                                tab.preview_state.image_inspection = Some(cx.new(|cx| {
                                    ImageInspectionState::new("image", image, natural_size, cx)
                                }));
                            }
                            changed = true;
                        }
                        Ok(Ok((RasterLoad::TooLarge { size, limit }, _))) => {
                            tab.deleted_on_disk = false;
                            tab.size = size;
                            tab.content_fingerprint = None;
                            tab.preview_state.raster_error =
                                Some(RasterPreviewError::TooLarge { size, limit });
                            tab.preview_state.image_inspection = None;
                            changed = true;
                        }
                        Ok(Err(error)) => {
                            tab.deleted_on_disk = false;
                            tab.content_fingerprint = None;
                            tab.preview_state.raster_error = Some(error);
                            changed = true;
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
            },
        )
        .detach();
    }

    /// Applies freshly read disk content to an open tab, preserving clamped cursor and scroll
    /// position, invalidating cached Markdown views, syncing LSP and syntax visuals, and
    /// immediately refreshing all preview state (Markdown, images, Mermaid, SVG, CSV/TSV).
    fn apply_reloaded_file(
        &mut self,
        rel_path: &str,
        fc: oxide_core::FileContent,
        cx: &mut Context<Self>,
    ) {
        let key = self.dirty_key(rel_path);
        let cache_prefix = format!("code-markdown-preview:{rel_path}:");
        self.markdown_views
            .borrow_mut()
            .remove_prefix(&cache_prefix);

        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        tab.loading = false;
        tab.syntax_diagnostics.clear();
        tab.buffer._syntax_diag_task = None;
        tab.load(&fc);
        tab.set_preview_content(fc.content.clone());
        tab.symbols_dirty = true;
        CoreGlobal::read(cx).core.set_editor_dirty(key, false);

        let editor_state = tab.buffer.editor_state.clone();
        let content_for_editor = fc.content.clone();
        let has_long_lines = tab.has_long_lines;
        let effective_lang = tab.effective_language();
        let word_wrap = self.settings.word_wrap;
        let render_whitespace = self.settings.render_whitespace;
        let srv = self.server_language_for(&effective_lang);
        let window_handle = self.window_handle.get();
        if let Some(window_handle) = window_handle {
            let _updated = window_handle.update(cx, |_, window, cx| {
                editor_state.update(cx, |s, cx| {
                    let prev_pos = s.cursor_position();
                    let prev_scroll = s.scroll_offset();
                    // Apply the long-line-guard-aware wrap/whitespace options before the reloaded
                    // content lands, so a 900KB single line is never laid out unwrapped even for
                    // one frame.
                    s.set_soft_wrap(
                        model::effective_soft_wrap(word_wrap, has_long_lines),
                        window,
                        cx,
                    );
                    s.set_show_whitespaces(
                        model::effective_show_whitespaces(render_whitespace, false, has_long_lines),
                        window,
                        cx,
                    );
                    s.set_value(content_for_editor, window, cx);
                    let line_count = s.text().lines_len();
                    let line = prev_pos.line.min(line_count.saturating_sub(1) as u32);
                    let line_len = s.text().line_len(line as usize) as u32;
                    let pos = EditorPosition::new(line, prev_pos.character.min(line_len));
                    s.set_cursor_position(pos, window, cx);
                    s.set_scroll_offset(prev_scroll, cx);
                });
            });
        }
        if let Some(tab) = self.model.tab(rel_path) {
            Self::sync_tab_diagnostics(tab, &[], cx);
        }
        self.sync_tab_visuals(rel_path, true, true, cx);
        if !fc.binary && self.trust_state == ProjectTrustState::Trusted {
            self.lsp
                .did_change(rel_path, srv.as_deref(), fc.content, cx, |v| &mut v.lsp);
            self.sync_lsp_to_tabs(cx);
        }
        if !fc.binary {
            self.refresh_tab_symbols_debounced(rel_path, cx);
            self.schedule_syntax_diagnostics(rel_path, cx);
        }
        self.reconcile_markdown_images(rel_path, cx);
        self.reconcile_mermaid_diagrams(rel_path, cx);
        self.refresh_vector_preview(rel_path, cx);
        self.rewatch_open_tabs(cx);
    }

    pub fn reload_tab(&mut self, rel_path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        if tab.loading {
            return;
        }
        tab.loading = true;
        tab.externally_modified = false;
        tab.deleted_on_disk = false;
        tab.syntax_diagnostics.clear();
        tab.buffer._syntax_diag_task = None;
        self.save_error = None;
        self.lsp.clear_diagnostics_for_path(rel_path);
        self.dismiss_diagnostic_hover(cx);
        if let Some(tab) = self.model.tab(rel_path) {
            Self::sync_tab_diagnostics(tab, &[], cx);
        }
        cx.notify();

        let rel_path = rel_path.to_string();
        let path_for_work = rel_path.clone();
        let source = self.source();
        self.window_handle.set(Some(window.window_handle()));
        run_core(
            cx,
            move |core| source.read_file(&core, &path_for_work),
            move |this, result, cx| {
                match result {
                    Ok(fc) => {
                        this.apply_reloaded_file(&rel_path, fc, cx);
                    }
                    Err(err) => {
                        if let Some(tab) = this.model.tab_mut(&rel_path) {
                            tab.loading = false;
                            if err.is_not_found() {
                                tab.deleted_on_disk = true;
                            }
                        }
                        if !err.is_not_found() {
                            this.save_error = Some(err.to_string());
                        }
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub(super) fn request_close_paths(
        &mut self,
        group: usize,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut dirty_paths = Vec::new();
        for path in paths {
            if self.model.is_path_open_in_other_group(group, &path) {
                self.record_closed_tab(group, &path, cx);
                self.model.remove_from_group(group, &path);
                continue;
            }
            let is_dirty = self.model.tab(&path).is_some_and(|t| t.dirty);
            if is_dirty {
                dirty_paths.push(path);
            } else {
                self.force_close_tab(&path, cx);
            }
        }
        self.persist_open_tabs(cx);
        cx.notify();

        if dirty_paths.is_empty() {
            return;
        }
        if dirty_paths.len() == 1 {
            self.request_close_tab(&dirty_paths[0], window, cx);
            return;
        }

        let entity = cx.entity();
        let count = dirty_paths.len();
        let paths_for_ok = dirty_paths.clone();
        let paths_for_save = dirty_paths.clone();
        let paths_for_discard = dirty_paths;
        let dialog_id = Rc::new(Cell::new(None));
        let dialog_id_build = Rc::clone(&dialog_id);
        let entity_ok = entity.clone();
        let opened_id = window.open_alert_dialog(cx, move |dialog, _, _| {
            let es = entity.clone();
            let ed = entity.clone();
            let eok = entity_ok.clone();
            let pok = paths_for_ok.clone();
            let ps = paths_for_save.clone();
            let pd = paths_for_discard.clone();
            let id_cancel = Rc::clone(&dialog_id_build);
            let id_discard = Rc::clone(&dialog_id_build);
            let id_save = Rc::clone(&dialog_id_build);
            dialog
                .title("Unsaved changes")
                .description(format!(
                    "{count} tabs have unsaved changes. Save before closing?"
                ))
                .on_ok(move |_, window, cx| {
                    eok.update(cx, |this, cx| {
                        for p in &pok {
                            this.save_file(p, true, window, cx);
                        }
                    });
                    true
                })
                .footer(
                    h_flex()
                        .gap(px(8.0))
                        .justify_end()
                        .child(
                            Button::new("tabs-close-cancel")
                                .ghost()
                                .label("Cancel")
                                .on_click(move |_, window, cx| {
                                    close_dialog_slot(&id_cancel, window, cx);
                                }),
                        )
                        .child(
                            Button::new("tabs-close-discard")
                                .danger()
                                .label("Discard All")
                                .on_click(move |_, window, cx| {
                                    ed.update(cx, |this, cx| {
                                        for p in &pd {
                                            this.force_close_tab(p, cx);
                                        }
                                    });
                                    close_dialog_slot(&id_discard, window, cx);
                                }),
                        )
                        .child(
                            Button::new("tabs-close-save")
                                .primary()
                                .label("Save & Close All")
                                .on_click(move |_, window, cx| {
                                    es.update(cx, |this, cx| {
                                        for p in &ps {
                                            this.save_file(p, true, window, cx);
                                        }
                                    });
                                    close_dialog_slot(&id_save, window, cx);
                                }),
                        ),
                )
        });
        dialog_id.set(Some(opened_id));
    }

    pub(super) fn request_close_other_tabs(
        &mut self,
        group: usize,
        keep_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.model.other_tabs_in_group(group, keep_path);
        self.request_close_paths(group, paths, window, cx);
    }

    pub(super) fn request_close_tabs_to_right(
        &mut self,
        group: usize,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = self.model.tabs_to_right(group, path);
        self.request_close_paths(group, paths, window, cx);
    }

    pub(super) fn close_saved_tabs(&mut self, group: usize, cx: &mut Context<Self>) {
        let tabs: Vec<String> = self.model.group_tabs(group).to_vec();
        for p in tabs {
            let is_dirty = self.model.tab(&p).is_some_and(|t| t.dirty);
            if is_dirty {
                continue;
            }
            if self.model.is_path_open_in_other_group(group, &p) {
                self.record_closed_tab(group, &p, cx);
                self.model.remove_from_group(group, &p);
            } else {
                self.force_close_tab(&p, cx);
            }
        }
        self.persist_open_tabs(cx);
        cx.notify();
    }

    pub(super) fn request_close_all_tabs(
        &mut self,
        group: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths: Vec<String> = self.model.group_tabs(group).to_vec();
        self.request_close_paths(group, paths, window, cx);
    }

    pub(super) fn on_save_file_action(
        &mut self,
        _: &SaveFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_active(window, cx);
    }

    pub(super) fn on_save_all_action(
        &mut self,
        _: &SaveAllFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_all(window, cx);
    }

    pub(super) fn activate_tab_by_index(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let group = self.model.active_group_index();
        if let Some(path) = self.model.group_tabs(group).get(index).cloned() {
            self.dismiss_diagnostic_hover(cx);
            self.model.activate_in_group(group, &path);
            self.save_error = None;
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn request_close_tab_in_group(
        &mut self,
        group: usize,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_path_open_in_other_group(group, rel_path) {
            self.record_closed_tab(group, rel_path, cx);
            self.model.remove_from_group(group, rel_path);
            self.persist_open_tabs(cx);
            cx.notify();
            return;
        }
        self.request_close_tab(rel_path, window, cx);
    }

    pub(super) fn split_tab_to_side(
        &mut self,
        rel_path: &str,
        to_right: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.split_tab_to_side(rel_path, to_right) {
            self.save_error = None;
            self.dismiss_diagnostic_hover(cx);
            self.persist_open_tabs(cx);
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn move_tab_to_group(
        &mut self,
        from_group: usize,
        rel_path: &str,
        to_group: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.move_tab_to_group(from_group, rel_path, to_group) {
            self.save_error = None;
            self.dismiss_diagnostic_hover(cx);
            self.persist_open_tabs(cx);
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn move_tab_to_index(
        &mut self,
        from_group: usize,
        rel_path: &str,
        to_group: usize,
        target_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .model
            .move_tab_to_index(from_group, rel_path, to_group, target_index)
        {
            self.save_error = None;
            self.dismiss_diagnostic_hover(cx);
            self.persist_open_tabs(cx);
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_reopen_closed_tab_action(
        &mut self,
        _: &ReopenClosedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reopen_closed_tab(window, cx);
    }

    pub(super) fn on_split_editor_right_action(
        &mut self,
        _: &SplitEditorRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_active_tab_right(window, cx);
    }

    pub(super) fn on_focus_next_editor_group_action(
        &mut self,
        _: &FocusNextEditorGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.focus_next_group() {
            self.save_error = None;
            self.dismiss_diagnostic_hover(cx);
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_focus_previous_editor_group_action(
        &mut self,
        _: &FocusPreviousEditorGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.focus_previous_group() {
            self.save_error = None;
            self.dismiss_diagnostic_hover(cx);
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_move_tab_to_other_group_action(
        &mut self,
        _: &MoveTabToOtherGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_active_tab_to_other_group(window, cx);
    }

    pub(super) fn on_close_file_tab_action(
        &mut self,
        _: &CloseFileTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let group = self.model.active_group_index();
        if let Some(active) = self.model.group_active_path(group).map(str::to_string) {
            self.request_close_tab_in_group(group, &active, window, cx);
        }
    }

    pub(super) fn on_next_file_tab_action(
        &mut self,
        _: &NextFileTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = self.model.adjacent_index(true) {
            self.activate_tab_by_index(next, window, cx);
        }
    }

    pub(super) fn on_previous_file_tab_action(
        &mut self,
        _: &PreviousFileTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.model.adjacent_index(false) {
            self.activate_tab_by_index(prev, window, cx);
        }
    }

    pub(super) fn on_pin_file_tab_action(
        &mut self,
        _: &PinFileTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab_mut()
            && tab.unpinned
        {
            tab.unpinned = false;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[gpui_kit::test]
    async fn externally_modified_file_shows_reload_button_and_reloads_content(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/notes.txt"), "hello v1\n").expect("write v1");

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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("src/notes.txt".to_string(), true, window, cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert_eq!(tab.buffer.editor_state.read(cx).value(), "hello v1\n");
            assert!(!tab.externally_modified);
        });
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_none());
        });

        // Make the buffer dirty so an external edit shows the conflict banner instead of
        // silently reloading.
        view.update_in(window, |v, window, cx| {
            v.set_active_editor_text("local edit\n", window, cx);
        });
        window.run_until_parked();

        // Modify the file on disk externally and check for disk changes.
        std::fs::write(repo.join("src/notes.txt"), "hello v2\n").expect("write v2");
        view.update(window, |v, cx| {
            v.check_open_tabs_on_disk(cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(tab.externally_modified);
            assert!(tab.dirty);
            assert_eq!(tab.buffer.editor_state.read(cx).value(), "local edit\n");
        });

        // Clicking the Reload button updates the editor content and hides the banner.
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_some());
            win.click("code-reload-modified-btn", cx);
        })
        .expect("update window");
        cx.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(
                !tab.externally_modified,
                "reload button should have cleared externally_modified"
            );
            assert_eq!(tab.buffer.editor_state.read(cx).value(), "hello v2\n");
            assert!(!tab.dirty);
        });
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_none());
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    async fn clean_markdown_file_silently_reloads_preview_and_buffer_without_banner(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        std::fs::write(repo.join("README.md"), "# Title v1\n\nBody v1\n").expect("write v1");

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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("README.md".to_string(), true, window, cx);
        });
        window.run_until_parked();

        std::fs::write(repo.join("README.md"), "# Title v2\n\nBody v2\n").expect("write v2");
        view.update(window, |v, cx| {
            v.check_open_tabs_on_disk(cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(!tab.externally_modified);
            assert!(!tab.deleted_on_disk);
            assert!(!tab.dirty);
            assert_eq!(
                tab.buffer.editor_state.read(cx).value(),
                "# Title v2\n\nBody v2\n"
            );
            assert_eq!(tab.preview_state.content, "# Title v2\n\nBody v2\n");
        });
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-externally-modified-banner").is_none());
            assert!(win.try_find("code-reload-modified-btn").is_none());
        });
    }

    #[gpui_kit::test]
    async fn dirty_markdown_reload_updates_both_buffer_and_preview_content(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        std::fs::write(repo.join("notes.md"), "# Original\n").expect("write v1");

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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("notes.md".to_string(), true, window, cx);
        });
        window.run_until_parked();

        view.update_in(window, |v, window, cx| {
            v.set_active_editor_text("# Local draft\n", window, cx);
        });
        window.run_until_parked();

        std::fs::write(repo.join("notes.md"), "# External v2\n").expect("write v2");
        view.update(window, |v, cx| {
            v.check_open_tabs_on_disk(cx);
        });
        window.run_until_parked();

        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            win.click("code-reload-modified-btn", cx);
        })
        .expect("update window");
        cx.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(!tab.externally_modified);
            assert!(!tab.dirty);
            assert_eq!(tab.buffer.editor_state.read(cx).value(), "# External v2\n");
            assert_eq!(tab.preview_state.content, "# External v2\n");
        });
    }

    #[gpui_kit::test]
    async fn deleted_file_shows_banner_keeps_buffer_and_save_recreates_it(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/app.rs"), "fn main() {}\n").expect("write v1");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        core.set_project_trusted(project.id, true)
            .expect("trust project");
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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("src/app.rs".to_string(), true, window, cx);
        });
        window.run_until_parked();

        std::fs::remove_file(repo.join("src/app.rs")).expect("remove");
        view.update(window, |v, cx| {
            v.check_open_tabs_on_disk(cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(tab.deleted_on_disk);
            assert!(!tab.externally_modified);
            assert_eq!(tab.buffer.editor_state.read(cx).value(), "fn main() {}\n");
        });

        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-deleted-on-disk-banner").is_some());
            win.click("code-save-deleted-btn", cx);
        })
        .expect("update window");
        cx.run_until_parked();

        assert_eq!(
            std::fs::read_to_string(repo.join("src/app.rs")).expect("recreated file"),
            "fn main() {}\n"
        );
        view.read_with(window, |v, _| {
            let tab = v.active_tab().expect("active tab");
            assert!(!tab.deleted_on_disk);
            assert!(!tab.dirty);
        });
    }

    #[gpui_kit::test]
    async fn ssh_code_workbench_shows_ssh_badges_in_breadcrumb_and_status_bar(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });

        let ssh = oxide_core::TerminalSshHost {
            connection_key: "oxide:prod".to_owned(),
            alias: "prod".to_owned(),
            endpoint: "alice@prod".to_owned(),
        };
        let (handle, view) = {
            use std::future::Future as _;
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
                        cx.new(|cx| {
                            CodeWorkbenchView::new_ssh(
                                ssh,
                                "/home/test".to_owned(),
                                Rc::new(|_, _| {}),
                                cx,
                            )
                        })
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
                std::task::Poll::Pending => panic!("test window task did not complete"),
            }
        };

        cx.update_window(handle, |_, win, cx| {
            view.update(cx, |v, cx| {
                assert_eq!(v.ssh_host().map(|s| s.alias.as_str()), Some("prod"));
                v.open_file("src/main.rs".to_owned(), true, win, cx);
            });
        })
        .expect("update window");
        cx.run_until_parked();

        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-breadcrumb-ssh-badge").is_some());
            assert!(win.try_find("code-status-ssh-badge").is_some());
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    async fn split_right_creates_two_groups_with_shared_buffer_narrow_collapse_and_auto_collapse(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/a.rs"), "fn a() {}\n").expect("write a");
        std::fs::write(repo.join("src/b.rs"), "fn b() {}\n").expect("write b");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        core.set_project_trusted(project.id, true)
            .expect("trust project");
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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("src/a.rs".to_string(), true, window, cx);
            v.open_file("src/b.rs".to_string(), true, window, cx);
        });
        window.run_until_parked();

        // Split the active tab right with the shortcut's action: the tab bar has no button for it.
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-split-right-btn").is_none());
        })
        .expect("update window");
        view.update_in(window, |v, window, cx| v.focus(window, cx));
        window.dispatch_action(SplitEditorRight);
        cx.run_until_parked();

        view.read_with(window, |v, _| {
            assert_eq!(v.editor_group_count(), 2);
            assert_eq!(v.active_editor_group(), 1);
            assert_eq!(v.editor_group_tabs(0), ["src/a.rs", "src/b.rs"]);
            assert_eq!(v.editor_group_tabs(1), ["src/b.rs"]);
            assert_eq!(v.open_tab_count(), 2);
        });

        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-editor-group-0").is_some());
            assert!(win.try_find("code-editor-group-1").is_some());
            assert!(win.try_find("code-editor-group-split-handle").is_some());
        })
        .expect("update window");

        // Shared buffer edit updates dirty state and text for both groups.
        view.update_in(window, |v, window, cx| {
            v.set_active_editor_text("fn b() { /* edited */ }\n", window, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert_eq!(v.dirty_count(), 1);
            let tab = v.active_tab().expect("active tab");
            assert_eq!(
                tab.buffer.editor_state.read(cx).value(),
                "fn b() { /* edited */ }\n"
            );
            assert!(tab.dirty);
        });

        // Narrow width collapses visually without discarding group 1's tabs.
        window.simulate_resize(gpui_kit::size(
            px(model::MIN_EDITOR_GROUP_WIDTH * 2.0 - 20.0),
            px(700.0),
        ));
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
        })
        .expect("update window");
        cx.run_until_parked();
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-editor-group-1").is_none());
        })
        .expect("update window");
        view.read_with(window, |v, _| {
            assert!(v.is_editor_split_collapsed());
            assert_eq!(v.editor_group_count(), 2);
            assert_eq!(v.editor_group_tabs(1), ["src/b.rs"]);
        });

        // Widening restores side-by-side layout.
        window.simulate_resize(gpui_kit::size(px(900.0), px(700.0)));
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
        })
        .expect("update window");
        cx.run_until_parked();
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-editor-group-1").is_some());
        })
        .expect("update window");

        // Closing the shared tab from group 1 collapses to 1 group while preserving dirty buffer.
        view.update_in(window, |v, window, cx| {
            v.request_close_tab_in_group(1, "src/b.rs", window, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert_eq!(v.editor_group_count(), 1);
            assert_eq!(v.active_editor_group(), 0);
            assert_eq!(v.dirty_count(), 1);
            assert_eq!(v.editor_group_tabs(0), ["src/a.rs", "src/b.rs"]);
        });
    }

    #[gpui_kit::test]
    async fn split_editor_groups_preserve_same_file_code_preview_split(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        std::fs::write(repo.join("README.md"), "# Hello\n").expect("write md");
        std::fs::write(repo.join("main.rs"), "fn main() {}\n").expect("write rs");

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
                            gpui_kit::size(px(1200.0), px(700.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("main.rs".to_string(), true, window, cx);
            v.open_file("README.md".to_string(), true, window, cx);
            v.set_maximized_code(true, cx);
            v.set_active_view_mode(FileViewMode::Split, window, cx);
            v.split_active_tab_right(window, cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert_eq!(v.editor_group_count(), 2);
            assert_eq!(v.active_view_mode(), Some(FileViewMode::Split));
        });
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-editor-group-0").is_some());
            assert!(win.try_find("code-editor-group-1").is_some());
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    async fn session_restore_reopens_tabs_groups_ratio_cursor_and_skips_missing_files(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/a.rs"), "line1\nline2\nline3\nline4\n").expect("write a");
        std::fs::write(repo.join("src/b.rs"), "fn b() {}\nfn c() {}\n").expect("write b");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage.clone(), cx);
        });

        let pid = project.id;
        let ppath = project.path.clone();
        let (handle, view) = {
            use std::future::Future as _;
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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        // Open a.rs and b.rs, split right, move cursor in a.rs, persist.
        view.update_in(window, |v, window, cx| {
            v.open_file("src/a.rs".to_string(), true, window, cx);
            v.open_file("src/b.rs".to_string(), true, window, cx);
            v.split_tab_to_side("src/b.rs", true, window, cx);
            v.model.set_editor_split_ratio(0.62);
        });
        window.run_until_parked();
        view.update_in(window, |v, window, cx| {
            if let Some(tab) = v.model.tab("src/a.rs") {
                tab.buffer.editor_state.update(cx, |ed, cx| {
                    ed.set_cursor_position(EditorPosition::new(2, 3), window, cx);
                });
            }
            v.persist_session(cx);
        });
        window.run_until_parked();

        // Inject a missing file into the persisted session and remove it from disk.
        let mut persisted =
            CodeWorkbenchView::saved_code_session(&storage, &pid.to_string()).expect("saved");
        persisted.groups[0].tabs.push("src/missing.rs".to_string());
        storage.write(&keys::code_tabs(&pid.to_string()), &persisted);

        // Fresh workbench restores layout, cursor, and skips missing file without error.
        let ppath2 = project.path;
        let fresh = window.update(|win, cx| {
            let wh = win.window_handle();
            cx.new(|cx| {
                CodeWorkbenchView::new(pid, ppath2, Rc::new(|_, _| {}), cx).with_window_handle(wh)
            })
        });
        fresh.update_in(window, |v, window, cx| {
            assert!(v.restore_session(window, cx));
        });
        window.run_until_parked();

        fresh.read_with(window, |v, cx| {
            assert!(
                v.save_error.is_none(),
                "missing file must not set save_error"
            );
            assert_eq!(v.editor_group_count(), 2);
            assert!((v.editor_split_ratio() - 0.62).abs() < 0.01);
            assert_eq!(v.editor_group_tabs(0), ["src/a.rs", "src/b.rs"]);
            assert_eq!(v.editor_group_tabs(1), ["src/b.rs"]);
            let a_tab = v.model.tab("src/a.rs").expect("a.rs restored");
            assert_eq!(
                a_tab.buffer.editor_state.read(cx).cursor_position(),
                EditorPosition::new(2, 3)
            );
        });

        // Turning Session restore off clears persisted Code session state immediately.
        preferences::set_restore_session(&storage, false);
        assert!(CodeWorkbenchView::saved_code_session(&storage, &pid.to_string()).is_none());
    }

    #[gpui_kit::test]
    async fn reopen_closed_tab_restores_in_lifo_order_with_group_and_cursor(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/a.rs"), "a1\na2\na3\n").expect("write a");
        std::fs::write(repo.join("src/b.rs"), "b1\nb2\nb3\n").expect("write b");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });

        let pid = project.id;
        let ppath = project.path;
        let (handle, view) = {
            use std::future::Future as _;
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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("src/a.rs".to_string(), true, window, cx);
            v.open_file("src/b.rs".to_string(), true, window, cx);
        });
        window.run_until_parked();

        view.update_in(window, |v, window, cx| {
            if let Some(tab) = v.model.tab("src/b.rs") {
                tab.buffer.editor_state.update(cx, |ed, cx| {
                    ed.set_cursor_position(EditorPosition::new(1, 2), window, cx);
                });
            }
            v.request_close_tab_in_group(0, "src/a.rs", window, cx);
            v.request_close_tab_in_group(0, "src/b.rs", window, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, _| assert_eq!(v.open_tab_count(), 0));

        // First reopen restores src/b.rs (LIFO) with cursor preserved.
        view.update_in(window, |v, window, cx| {
            assert!(v.reopen_closed_tab(window, cx));
        });
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert_eq!(v.active_path(), Some("src/b.rs"));
            let b_tab = v.model.tab("src/b.rs").expect("b.rs");
            assert_eq!(
                b_tab.buffer.editor_state.read(cx).cursor_position(),
                EditorPosition::new(1, 2)
            );
        });

        // Second reopen restores src/a.rs.
        view.update_in(window, |v, window, cx| {
            assert!(v.reopen_closed_tab(window, cx));
        });
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert_eq!(v.open_tab_count(), 2);
            assert_eq!(v.active_path(), Some("src/a.rs"));
        });
    }

    #[gpui_kit::test]
    async fn duplicate_filenames_disambiguate_drag_reorder_persists_and_batch_close_respects_dirty(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src/auth")).expect("mkdir auth");
        std::fs::create_dir_all(repo.join("src/users")).expect("mkdir users");
        std::fs::write(repo.join("src/auth/mod.rs"), "// auth\n").expect("write auth");
        std::fs::write(repo.join("src/users/mod.rs"), "// users\n").expect("write users");
        std::fs::write(repo.join("src/main.rs"), "fn main() {}\n").expect("write main");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage.clone(), cx);
        });

        let pid = project.id;
        let ppath = project.path;
        let (handle, view) = {
            use std::future::Future as _;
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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
        let window = &mut window;

        view.update_in(window, |v, window, cx| {
            v.open_file("src/auth/mod.rs".to_string(), true, window, cx);
            v.open_file("src/users/mod.rs".to_string(), true, window, cx);
            v.open_file("src/main.rs".to_string(), true, window, cx);
        });
        window.run_until_parked();

        // Disambiguation hints appear for the duplicate mod.rs tabs only.
        view.read_with(window, |v, _| {
            assert_eq!(
                v.tab_disambiguation_hint("src/auth/mod.rs").as_deref(),
                Some("auth")
            );
            assert_eq!(
                v.tab_disambiguation_hint("src/users/mod.rs").as_deref(),
                Some("users")
            );
            assert_eq!(v.tab_disambiguation_hint("src/main.rs"), None);
        });

        // Reorder main.rs to front and verify persisted order matches.
        view.update_in(window, |v, window, cx| {
            v.move_tab_to_index_for_test(0, "src/main.rs", 0, 0, window, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert_eq!(
                v.editor_group_tabs(0),
                ["src/main.rs", "src/auth/mod.rs", "src/users/mod.rs"]
            );
        });
        let saved =
            CodeWorkbenchView::saved_code_session(&storage, &pid.to_string()).expect("saved");
        assert_eq!(
            saved.groups[0].tabs,
            ["src/main.rs", "src/auth/mod.rs", "src/users/mod.rs"]
        );

        // Close Saved closes clean tabs while keeping dirty tabs open.
        view.update_in(window, |v, window, cx| {
            v.set_active_editor_text("fn main() { /* dirty */ }\n", window, cx);
        });
        window.run_until_parked();
        view.update(window, |v, cx| {
            v.close_saved_tabs(0, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert_eq!(v.editor_group_tabs(0), ["src/main.rs"]);
        });

        // Reopening auth/mod.rs alone leaves no disambiguation hint.
        view.update_in(window, |v, window, cx| {
            v.open_file("src/auth/mod.rs".to_string(), true, window, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert_eq!(v.tab_disambiguation_hint("src/auth/mod.rs"), None);
        });
    }

    /// Opens a workbench on `rel_path` (with `content`) using `settings`, mirroring the other
    /// test helpers but letting each test pin the editor preferences it cares about.
    fn open_workbench_with_settings(
        cx: &mut gpui_kit::TestAppContext,
        settings: &CodeEditorSettings,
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
        preferences::set_code_editor(&storage, settings);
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
                    move |window, cx| {
                        let wh = window.window_handle();
                        cx.new(|cx| {
                            CodeWorkbenchView::new(pid, ppath, Rc::new(|_, _| {}), cx)
                                .with_window_handle(wh)
                        })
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
    async fn long_line_guard_forces_wrap_and_hides_whitespace_on_a_huge_log(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;

        // One line well over LONG_LINE_GUARD_BYTES, full of JSON brackets, spaces, tabs and a
        // non-ASCII glyph. Default settings: word_wrap Off, bracket_pair_colorization on,
        // render_whitespace Selection.
        let chunk = "{\"ts\":1,\"msg\":\"hello world\",\"data\":{\"a\":[1,2]},\"ok\":true}\t✔\t";
        let mut long_line = String::new();
        while long_line.len() < 900 * 1024 {
            long_line.push_str(chunk);
        }
        assert!(oxide_code::brackets::text_has_long_lines(&long_line));

        let (mut window, view, _temp) = open_workbench_with_settings(
            cx,
            &CodeEditorSettings::default(),
            "logs/app.log",
            &long_line,
        );

        view.read_with(&window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(
                tab.has_long_lines,
                "a 900KB single line must trip the long-line guard"
            );
            let (soft_wrap, show_whitespaces) = v
                .effective_editor_options("logs/app.log", cx)
                .expect("resolved options for the open tab");
            assert!(
                soft_wrap,
                "the guard must force soft wrap on even with word_wrap Off"
            );
            assert!(
                !show_whitespaces,
                "the guard must force whitespace off over a huge line"
            );
            assert!(
                v.active_bracket_color_ranges(cx).is_empty(),
                "the guarded line must not flood the bracket colorizer"
            );
        });

        // A mouse move across the huge wrapped line plus a frame render must work cleanly.
        window.simulate_mouse_move(point(px(100.), px(100.)), None, Default::default());
        window.run_until_parked();
        window.update(|win, cx| {
            win.render_frame(cx);
        });
    }

    #[gpui_kit::test]
    async fn reload_settings_keeps_the_long_line_guard_on_an_open_tab(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        // `word_wrap Off` and `render_whitespace All` are the settings the guard must override on
        // a long-line tab, both when the file opens and when the settings are reloaded.
        let settings = CodeEditorSettings {
            word_wrap: WordWrapOption::Off,
            render_whitespace: RenderWhitespaceOption::All,
            ..Default::default()
        };
        let chunk = "{\"ts\":1,\"msg\":\"hello world\",\"data\":{\"a\":[1,2]},\"ok\":true}\t✔\t";
        let mut long_line = String::new();
        while long_line.len() < 900 * 1024 {
            long_line.push_str(chunk);
        }
        assert!(oxide_code::brackets::text_has_long_lines(&long_line));

        let (mut window, view, _temp) =
            open_workbench_with_settings(cx, &settings, "logs/app.log", &long_line);

        view.read_with(&window, |v, cx| {
            let (soft_wrap, show_whitespaces) = v
                .effective_editor_options("logs/app.log", cx)
                .expect("resolved options for the open tab");
            assert!(
                soft_wrap,
                "the guard forces soft wrap on even with word_wrap Off"
            );
            assert!(
                !show_whitespaces,
                "the guard forces whitespace off over a huge line"
            );
        });

        // A settings reload must not flip a guarded tab back to the raw settings.
        view.update_in(&mut window, |v, win, cx| {
            v.reload_settings(win, cx);
        });
        window.run_until_parked();

        view.read_with(&window, |v, cx| {
            let tab = v.active_tab().expect("active tab");
            assert!(
                tab.has_long_lines,
                "the tab must still be guarded after the reload"
            );
            let (soft_wrap, show_whitespaces) = v
                .effective_editor_options("logs/app.log", cx)
                .expect("resolved options for the open tab");
            assert!(
                soft_wrap,
                "reload_settings must keep the guard's soft wrap on a long-line tab"
            );
            assert!(
                !show_whitespaces,
                "reload_settings must keep the guard's whitespace off over a huge line"
            );
        });
    }

    #[gpui_kit::test]
    async fn render_whitespace_selection_follows_the_editor_selection(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let settings = CodeEditorSettings {
            render_whitespace: RenderWhitespaceOption::Selection,
            ..Default::default()
        };
        let (mut window, view, _temp) = open_workbench_with_settings(
            cx,
            &settings,
            "src/notes.txt",
            "fn main() {\n    let a = [1, 2];\n}\n",
        );

        // With no selection, `Selection` hides whitespace.
        view.read_with(&window, |v, cx| {
            let (_, show) = v
                .effective_editor_options("src/notes.txt", cx)
                .expect("resolved options");
            assert!(
                !show,
                "`Selection` hides whitespace when there is no selection"
            );
        });

        // A non-empty selection makes `Selection` show whitespace.
        view.update_in(&mut window, |v, _window, cx| {
            let editor_state = v
                .active_tab()
                .expect("active tab")
                .buffer
                .editor_state
                .clone();
            editor_state.update(cx, |s, cx| {
                s.set_selected_range(0..5, cx);
            });
        });
        window.run_until_parked();

        view.read_with(&window, |v, cx| {
            let (_, show) = v
                .effective_editor_options("src/notes.txt", cx)
                .expect("resolved options");
            assert!(
                show,
                "`Selection` shows whitespace when the selection is non-empty"
            );
        });
    }

    #[gpui_kit::test]
    async fn render_whitespace_all_shows_whitespace_without_a_selection(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let settings = CodeEditorSettings {
            render_whitespace: RenderWhitespaceOption::All,
            ..Default::default()
        };
        let (_window, view, _temp) = open_workbench_with_settings(
            cx,
            &settings,
            "src/notes.txt",
            "fn main() {\n    let a = [1, 2];\n}\n",
        );
        view.read_with(&_window, |v, cx| {
            let (_, show) = v
                .effective_editor_options("src/notes.txt", cx)
                .expect("resolved options");
            assert!(show, "`All` shows whitespace regardless of the selection");
        });
    }

    #[gpui_kit::test]
    async fn render_whitespace_none_hides_whitespace(cx: &mut gpui_kit::TestAppContext) {
        let settings = CodeEditorSettings {
            render_whitespace: RenderWhitespaceOption::None,
            ..Default::default()
        };
        let (_window, view, _temp) = open_workbench_with_settings(
            cx,
            &settings,
            "src/notes.txt",
            "fn main() {\n    let a = [1, 2];\n}\n",
        );
        view.read_with(&_window, |v, cx| {
            let (_, show) = v
                .effective_editor_options("src/notes.txt", cx)
                .expect("resolved options");
            assert!(!show, "`None` hides whitespace regardless of the selection");
        });
    }
}
