//! Opening, saving, closing and watching the files behind the tabs.

use super::*;

impl CodeWorkbenchView {
    fn persist_open_tabs(&self, cx: &App) {
        let Some(pid) = self.project_id else {
            return;
        };
        let paths: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        CoreGlobal::read(cx)
            .storage
            .write(&keys::code_tabs(&pid.to_string()), &paths);
    }

    pub fn open_file(
        &mut self,
        rel_path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.path == rel_path) {
            if pin {
                existing.unpinned = false;
            }
            let is_preview = existing.view_mode == FileViewMode::Preview;
            let needs_symbols = existing.symbols_dirty || existing.symbols.is_empty();
            self.active_path = Some(rel_path.clone());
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

        let lang = editor_language(&rel_path).to_string();
        let capability = preview_capability(&rel_path, None);
        let view_mode = if capability.is_dual_mode() || capability.is_preview_only() {
            FileViewMode::Preview
        } else {
            FileViewMode::Code
        };
        let editor_state = self.create_editor_state(&lang, window, cx);
        let (
            bracket_match_decorations,
            bracket_color_decorations,
            word_occurrence_decorations,
            gutter_decorations,
            overview_decorations,
        ) = editor_state.update(cx, |s, cx| {
            (
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_decorations_collection(Vec::new(), cx),
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_gutter_decorations_collection(Vec::new(), cx),
                s.create_overview_ruler_decorations_collection(Vec::new(), cx),
            )
        });
        let path_for_sub = rel_path.clone();
        let sub = cx.subscribe(&editor_state, move |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.on_editor_changed(&path_for_sub, &state, cx);
            }
        });
        let path_for_edits = rel_path.clone();
        let edits_sub = cx.subscribe(
            &editor_state,
            move |this, state, ev: &InputEditsEvent, cx| {
                this.on_editor_edits(&path_for_edits, &state, ev, cx);
            },
        );

        let path_for_obs = rel_path.clone();
        let observe_sub = cx.observe(&editor_state, move |this, state, cx| {
            let sel = state.read(cx).selected_range();
            let (changed, has_symbols) = this
                .tabs
                .iter()
                .find(|t| t.path == path_for_obs)
                .map(|t| (!t.loading && t.last_selection != sel, !t.symbols.is_empty()))
                .unwrap_or((false, false));
            if changed {
                this.sync_tab_visuals(&path_for_obs, false, false, cx);
                if has_symbols {
                    cx.notify();
                }
            }
            if let Some(sig) = &this.signature_help
                && sig.path == path_for_obs
                && this.active_path.as_deref() == Some(path_for_obs.as_str())
            {
                let s = state.read(cx);
                let cursor = s.cursor();
                if cursor != sig.cursor_offset && !is_inside_call(s.text(), cursor) {
                    this.signature_help = None;
                    cx.notify();
                }
            }
        });

        let new_tab = EditorTab {
            path: rel_path.clone(),
            unpinned: !pin,
            loading: true,
            saved_content: String::new(),
            dirty: false,
            externally_modified: false,
            binary: false,
            truncated: false,
            size: 0,
            line_ending: LineEnding::Lf,
            language_override: None,
            preview_capability: capability,
            view_mode,
            split_requested: false,
            preview_state: PreviewState::default(),
            code_middle_scroll: None,
            code_middle_scroll_tick: false,
            editor_state,
            gutter_decorations,
            overview_decorations,
            syntax_diagnostics: Vec::new(),
            _syntax_diag_task: None,
            last_text: String::new(),
            snippets: SnippetRegistry::default(),
            snippet_session: None,
            bracket_match_decorations,
            bracket_color_decorations,
            word_occurrence_decorations,
            last_selection: 0..0,
            cached_bracket_pairs: Vec::new(),
            last_bracket_match_ranges: Vec::new(),
            last_word_occurrence_ranges: Vec::new(),
            symbols: Vec::new(),
            symbols_dirty: true,
            symbols_task: None,
            _sub: sub,
            _observe_sub: observe_sub,
            _edits_sub: edits_sub,
        };

        if !pin && let Some(unpinned_ix) = self.tabs.iter().position(|t| t.unpinned && !t.dirty) {
            let removed = self.tabs.remove(unpinned_ix);
            let srv = self.server_language_for(&removed.effective_language());
            self.lsp.did_close(&removed.path, srv.as_deref());
            self.tabs.insert(unpinned_ix, new_tab);
        } else {
            self.tabs.push(new_tab);
        }

        self.active_path = Some(rel_path.clone());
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

        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let path_for_work = rel_path.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.read_file(pid, &path_for_work),
                None => core.read_folder_file(&root_path, &path_for_work),
            },
            move |this, result, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.path == rel_path) else {
                    return;
                };
                tab.loading = false;
                match result {
                    Ok(fc) => {
                        tab.binary = fc.binary;
                        tab.truncated = fc.truncated;
                        tab.size = fc.size;
                        tab.line_ending = LineEnding::detect(&fc.content);
                        tab.saved_content = fc.content.clone();
                        tab.last_text = fc.content.clone();
                        tab.preview_state.content = fc.content.clone();
                        tab.refresh_delimited_table();
                        tab.dirty = false;
                        tab.externally_modified = false;
                        let is_preview = tab.view_mode == FileViewMode::Preview;
                        let editor_state = tab.editor_state.clone();
                        let content_for_editor = fc.content.clone();
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        let pending = if this
                            .pending_jump
                            .as_ref()
                            .is_some_and(|j| j.path == rel_path)
                        {
                            this.pending_jump.take()
                        } else {
                            None
                        };
                        let should_focus_editor = !fc.binary
                            && !fc.truncated
                            && !is_preview
                            && this.active_path.as_deref() == Some(rel_path.as_str());
                        let workbench_focus_handle = this.focus_handle.clone();
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            let focus_in_workbench =
                                should_focus_editor && workbench_focus_handle.is_focused(window);
                            editor_state.update(cx, |s, cx| {
                                s.set_value(content_for_editor, window, cx);
                                if let Some(jump) = pending {
                                    let pos = EditorPosition::new(jump.line, jump.col);
                                    s.unfold_at(pos, cx);
                                    s.set_cursor_position(pos, window, cx);
                                    s.focus(window, cx);
                                } else if focus_in_workbench {
                                    s.focus(window, cx);
                                }
                            });
                        });
                        this.sync_tab_visuals(&rel_path, true, true, cx);
                        if !fc.binary {
                            this.trust_state = match project_id {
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
                        this.save_error = Some(err.to_string());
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
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let path_for_work = rel_path.clone();
        run_core(
            cx,
            move |core| {
                let read = match project_id {
                    Some(pid) => core.read_binary_file(pid, &path_for_work),
                    None => core.read_folder_binary_file(&root_path, &path_for_work),
                };
                match read {
                    Ok(BinaryFileRead::Loaded(content)) => {
                        let size = content.size();
                        decode_raster_image(format, content.into_bytes())
                            .map(|(image, natural_size)| RasterLoad::Loaded {
                                image,
                                natural_size,
                                size,
                            })
                            .map_err(RasterPreviewError::Decode)
                    }
                    Ok(BinaryFileRead::TooLarge { size, limit }) => {
                        Ok(RasterLoad::TooLarge { size, limit })
                    }
                    Err(error) => Err(RasterPreviewError::Read(error.to_string())),
                }
            },
            move |this, result, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|tab| tab.path == rel_path) else {
                    return;
                };
                tab.loading = false;
                tab.binary = true;
                tab.preview_state.raster_error = None;
                tab.preview_state.image_inspection = None;
                match result {
                    Ok(RasterLoad::Loaded {
                        image,
                        natural_size,
                        size,
                    }) => {
                        tab.size = size;
                        tab.preview_state.image_inspection =
                            Some(cx.new(|cx| {
                                ImageInspectionState::new("image", image, natural_size, cx)
                            }));
                    }
                    Ok(RasterLoad::TooLarge { size, limit }) => {
                        tab.size = size;
                        tab.preview_state.raster_error =
                            Some(RasterPreviewError::TooLarge { size, limit });
                    }
                    Err(error) => {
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
        let Some(active) = self.active_path.clone() else {
            return;
        };
        self.save_file(&active, false, window, cx);
    }

    pub fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty_paths: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.dirty && !t.binary && !t.truncated)
            .map(|t| t.path.clone())
            .collect();
        for path in dirty_paths {
            self.save_file(&path, false, window, cx);
        }
    }

    fn save_file(
        &mut self,
        rel_path: &str,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.binary || tab.truncated || !tab.dirty {
            if close_after_save {
                self.force_close_tab(rel_path, cx);
            }
            return;
        }
        let expected = tab.saved_content.clone();
        let current = tab.editor_text(cx);
        let editor_state = tab.editor_state.clone();
        let srv = self.server_language_for(&tab.effective_language());

        if self.settings.format_on_save
            && let Some(srv) = srv
            && let Some(task) = self.lsp.format_document(
                &srv,
                rel_path,
                &current,
                FormatOptions {
                    tab_size: u32::from(self.settings.tab_size),
                    insert_spaces: self.settings.insert_spaces,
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
                        && let Ok(Some(single_edit)) =
                            workspace_edit::coalesce_edits_for_editor(&current, &edits)
                    {
                        editor_state.update(cx, |s, cx| {
                            s.apply_lsp_edits(&vec![single_edit], window, cx);
                        });
                    }
                    let latest = editor_state.read(cx).value().to_string();
                    this.write_file_to_disk(&path_owned, expected, latest, close_after_save, cx);
                });
            })
            .detach();
            return;
        }

        self.write_file_to_disk(rel_path, expected, current, close_after_save, cx);
    }

    fn write_file_to_disk(
        &mut self,
        rel_path: &str,
        expected: String,
        current: String,
        close_after_save: bool,
        cx: &mut Context<Self>,
    ) {
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let path_owned = rel_path.to_string();
        let path_for_work = path_owned.clone();
        let current_for_work = current.clone();

        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.write_file(pid, &path_for_work, &expected, &current_for_work),
                None => {
                    core.write_folder_file(&root_path, &path_for_work, &expected, &current_for_work)
                }
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    let key = this.dirty_key(&path_owned);
                    CoreGlobal::read(cx).core.set_editor_dirty(key, false);
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path_owned) {
                        tab.saved_content = current.clone();
                        let now_value = tab.editor_text(cx);
                        tab.dirty = now_value != tab.saved_content;
                        tab.externally_modified = false;
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        this.lsp.did_save(&path_owned, srv.as_deref(), &current);
                    }
                    this.save_error = None;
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
        let is_dirty = self
            .tabs
            .iter()
            .find(|t| t.path == rel_path)
            .is_some_and(|t| t.dirty);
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

    fn force_close_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(idx) = self.tabs.iter().position(|t| t.path == rel_path) else {
            return;
        };
        let removed = self.tabs.remove(idx);
        let key = self.dirty_key(rel_path);
        CoreGlobal::read(cx).core.set_editor_dirty(key, false);
        let srv = self.server_language_for(&removed.effective_language());
        self.lsp.did_close(rel_path, srv.as_deref());

        if self.active_path.as_deref() == Some(rel_path) {
            self.active_path = if self.tabs.is_empty() {
                None
            } else {
                let next_idx = idx.min(self.tabs.len() - 1);
                Some(self.tabs[next_idx].path.clone())
            };
        }
        self.persist_open_tabs(cx);
        self.rewatch_open_tabs(cx);
        cx.notify();
    }

    fn rewatch_open_tabs(&mut self, cx: &mut Context<Self>) {
        self.watch_generation += 1;
        let mut dirs: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| {
                tab.path
                    .rsplit_once('/')
                    .map(|(dir, _)| dir.to_string())
                    .unwrap_or_default()
            })
            .collect();
        dirs.sort_unstable();
        dirs.dedup();
        if dirs.is_empty() {
            self.watcher = None;
            return;
        }
        let generation = self.watch_generation;
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.watch_project_folders(pid, &dirs),
                None => core.watch_folder_paths(&root_path, &dirs),
            },
            move |this, result, _| {
                if this.watch_generation == generation {
                    this.watcher = result.ok().flatten();
                }
            },
        )
        .detach();
    }

    pub(super) fn check_open_tabs_on_disk(&mut self, cx: &mut Context<Self>) {
        let tabs_to_check: Vec<(String, String)> = self
            .tabs
            .iter()
            .filter(|t| !t.loading && !t.binary)
            .map(|t| (t.path.clone(), t.saved_content.clone()))
            .collect();
        if tabs_to_check.is_empty() {
            return;
        }
        self.disk_check_generation += 1;
        let generation = self.disk_check_generation;
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        run_core(
            cx,
            move |core| {
                let mut results = Vec::with_capacity(tabs_to_check.len());
                for (path, saved_content) in tabs_to_check {
                    let read_res = match project_id {
                        Some(pid) => core.read_file(pid, &path),
                        None => core.read_folder_file(&root_path, &path),
                    };
                    if let Ok(fc) = read_res {
                        let modified = !fc.binary && fc.content != saved_content;
                        results.push((path, saved_content, modified));
                    }
                }
                Ok::<_, oxide_core::Error>(results)
            },
            move |this, result, cx| {
                if this.disk_check_generation != generation {
                    return;
                }
                let Ok(updates) = result else {
                    return;
                };
                let mut changed = false;
                for (path, checked_saved, modified) in updates {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path)
                        && !tab.loading
                        && tab.saved_content == checked_saved
                        && tab.externally_modified != modified
                    {
                        tab.externally_modified = modified;
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn reload_tab(&mut self, rel_path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.loading {
            return;
        }
        tab.loading = true;
        tab.externally_modified = false;
        self.save_error = None;
        cx.notify();

        let rel_path = rel_path.to_string();
        let path_for_work = rel_path.clone();
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| match project_id {
                Some(pid) => core.read_file(pid, &path_for_work),
                None => core.read_folder_file(&root_path, &path_for_work),
            },
            move |this, result, cx| {
                let key = this.dirty_key(&rel_path);
                let Some(tab) = this.tabs.iter_mut().find(|t| t.path == rel_path) else {
                    return;
                };
                tab.loading = false;
                match result {
                    Ok(fc) => {
                        tab.binary = fc.binary;
                        tab.truncated = fc.truncated;
                        tab.size = fc.size;
                        tab.line_ending = LineEnding::detect(&fc.content);
                        tab.saved_content = fc.content.clone();
                        tab.last_text = fc.content.clone();
                        tab.dirty = false;
                        tab.externally_modified = false;
                        CoreGlobal::read(cx).core.set_editor_dirty(key, false);

                        let editor_state = tab.editor_state.clone();
                        let content_for_editor = fc.content.clone();
                        let effective_lang = tab.effective_language();
                        let srv = this.server_language_for(&effective_lang);
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            editor_state.update(cx, |s, cx| {
                                let prev_pos = s.cursor_position();
                                s.set_value(content_for_editor, window, cx);
                                let line_count = s.text().lines_len();
                                let line = prev_pos.line.min(line_count.saturating_sub(1) as u32);
                                let line_len = s.text().line_len(line as usize) as u32;
                                let pos =
                                    EditorPosition::new(line, prev_pos.character.min(line_len));
                                s.set_cursor_position(pos, window, cx);
                            });
                        });
                        this.sync_tab_visuals(&rel_path, true, true, cx);
                        if !fc.binary && this.trust_state == ProjectTrustState::Trusted {
                            this.lsp
                                .did_change(&rel_path, srv.as_deref(), fc.content, cx, |v| {
                                    &mut v.lsp
                                });
                            this.sync_lsp_to_tabs(cx);
                        }
                        if !fc.binary {
                            this.schedule_syntax_diagnostics(&rel_path, cx);
                        }
                    }
                    Err(err) => {
                        this.save_error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub(super) fn close_other_tabs(&mut self, keep_path: &str, cx: &mut Context<Self>) {
        let to_close: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.path != keep_path && !t.dirty)
            .map(|t| t.path.clone())
            .collect();
        for p in to_close {
            self.force_close_tab(&p, cx);
        }
    }

    pub(super) fn close_all_clean_tabs(&mut self, cx: &mut Context<Self>) {
        let to_close: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| !t.dirty)
            .map(|t| t.path.clone())
            .collect();
        for p in to_close {
            self.force_close_tab(&p, cx);
        }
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
        if let Some(path) = self.tabs.get(index).map(|t| t.path.clone()) {
            self.active_path = Some(path);
            self.save_error = None;
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn on_close_file_tab_action(
        &mut self,
        _: &CloseFileTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.active_path.clone() {
            self.request_close_tab(&active, window, cx);
        }
    }

    pub(super) fn on_next_file_tab_action(
        &mut self,
        _: &NextFileTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.len() < 2 {
            return;
        }
        let current = self
            .active_path
            .as_deref()
            .and_then(|p| self.tabs.iter().position(|t| t.path == p))
            .unwrap_or(0);
        let next = (current + 1) % self.tabs.len();
        self.activate_tab_by_index(next, window, cx);
    }

    pub(super) fn on_previous_file_tab_action(
        &mut self,
        _: &PreviousFileTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.len() < 2 {
            return;
        }
        let current = self
            .active_path
            .as_deref()
            .and_then(|p| self.tabs.iter().position(|t| t.path == p))
            .unwrap_or(0);
        let prev = if current == 0 {
            self.tabs.len() - 1
        } else {
            current - 1
        };
        self.activate_tab_by_index(prev, window, cx);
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
        let storage = crate::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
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
            assert_eq!(tab.editor_state.read(cx).value(), "hello v1\n");
            assert!(!tab.externally_modified);
        });
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_none());
        });

        // Modify the file on disk externally and check for disk changes.
        std::fs::write(repo.join("src/notes.txt"), "hello v2\n").expect("write v2");
        view.update(window, |v, cx| {
            v.check_open_tabs_on_disk(cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            let tab = v.active_tab().expect("active tab");
            assert!(tab.externally_modified);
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
            assert_eq!(tab.editor_state.read(cx).value(), "hello v2\n");
            assert!(!tab.dirty);
        });
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("code-reload-modified-btn").is_none());
        })
        .expect("update window");
    }
}
