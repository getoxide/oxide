//! Rename, format, signature help and workspace edits.

use super::*;

impl CodeWorkbenchView {
    pub fn apply_workspace_edit(
        &mut self,
        edit: &lsp_types::WorkspaceEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let raw_entries = match workspace_edit::extract_workspace_text_edits(edit) {
            Ok(entries) => entries,
            Err(err) => {
                self.save_error = Some(err.clone());
                cx.notify();
                return Task::ready(Err(err));
            }
        };
        if raw_entries.is_empty() {
            self.save_error = None;
            cx.notify();
            return Task::ready(Ok(()));
        }

        let root_path = self.root_path.clone();
        let project_id = self.project_id;
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);

        cx.spawn_in(window, async move |this, cx| {
            // Phase 1 (off UI thread): validate ALL target URIs against the Project root (ADR-0016).
            let validated = match cx
                .background_executor()
                .spawn(async move {
                    let mut validated = Vec::with_capacity(raw_entries.len());
                    for (uri, edits) in raw_entries {
                        let rel_path = workspace_edit::resolve_project_uri(&root_path, &uri)?;
                        validated.push((rel_path, edits));
                    }
                    Ok::<_, String>(validated)
                })
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    let _updated = this.update_in(cx, |this, _, cx| {
                        this.save_error = Some(err.clone());
                        cx.notify();
                    });
                    return Err(err);
                }
            };

            // Phase 2 (foreground): partition open-tab vs unopened-file targets and validate open-tab edits.
            struct OpenTabPlan {
                editor_state: Entity<EditorState>,
                expected_text: String,
                single_edit: Option<lsp_types::TextEdit>,
            }

            let partitioned = this.update_in(cx, |this, _, cx| {
                let mut open_plans = Vec::new();
                let mut unopened_entries = Vec::new();

                for (rel_path, edits) in validated {
                    if let Some(tab) = this.model.tab(&rel_path) {
                        let current_text = tab.editor_text(cx);
                        let single_edit =
                            workspace_edit::coalesce_edits_for_editor(&current_text, &edits)?;
                        open_plans.push(OpenTabPlan {
                            editor_state: tab.buffer.editor_state.clone(),
                            expected_text: current_text,
                            single_edit,
                        });
                    } else {
                        unopened_entries.push((rel_path, edits));
                    }
                }

                Ok::<_, String>((open_plans, unopened_entries))
            });

            let (open_plans, unopened_entries) = match partitioned {
                Ok(Ok(pair)) => pair,
                Ok(Err(err)) => {
                    let _updated = this.update_in(cx, |this, _, cx| {
                        this.save_error = Some(err.clone());
                        cx.notify();
                    });
                    return Err(err);
                }
                Err(_) => return Err("Code workbench is no longer open".to_string()),
            };

            // Phase 3 (off UI thread): read all unopened files, compute edits, and write with rollback.
            if !unopened_entries.is_empty() {
                let Some(pid) = project_id else {
                    return Err("Multi-file edits require a registered Project".to_string());
                };
                let write_res = cx
                    .background_executor()
                    .spawn(async move {
                        workspace_edit::apply_unopened_file_edits_with_rollback(
                            &core,
                            pid,
                            unopened_entries,
                        )
                    })
                    .await;

                if let Err(err) = write_res {
                    let _updated = this.update_in(cx, |this, _, cx| {
                        this.save_error = Some(err.clone());
                        cx.notify();
                    });
                    return Err(err);
                }
            }

            // Phase 4 (foreground): apply open-tab edits only after all unopened-file writes succeed.
            let applied = this.update_in(cx, |this, window, cx| {
                for plan in open_plans {
                    if let Some(single_edit) = plan.single_edit
                        && plan.editor_state.read(cx).value() == plan.expected_text
                    {
                        plan.editor_state.update(cx, |s, cx| {
                            s.apply_lsp_edits(&vec![single_edit], window, cx);
                        });
                    }
                }
                this.save_error = None;
                cx.notify();
            });
            if applied.is_err() {
                return Err("Code workbench is no longer open".to_string());
            }

            Ok(())
        })
    }

    pub(super) fn on_trigger_completions_action(
        &mut self,
        _: &TriggerCompletions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |state, cx| state.show_completions(window, cx));
    }

    pub(super) fn on_quick_fix_action(
        &mut self,
        _: &QuickFix,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |state, cx| state.focus(window, cx));
        window.dispatch_action(Box::new(ToggleCodeActions), cx);
    }

    pub(super) fn on_show_hover_action(
        &mut self,
        _: &ShowHover,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |s, cx| {
            s.show_hover(window, cx);
        });
    }

    pub(super) fn on_rename_symbol_action(
        &mut self,
        _: &RenameSymbol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        if truncated {
            self.save_error = Some("Cannot rename symbol in a truncated file".to_string());
            cx.notify();
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let rel_path = tab.path.clone();
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            self.save_error = Some("Rename symbol is not supported for this file".to_string());
            cx.notify();
            return;
        };
        let Some((rename_ok, prepare_ok)) = self.lsp.rename_support(&srv) else {
            self.save_error = Some("Language server is not ready".to_string());
            cx.notify();
            return;
        };
        if !rename_ok {
            self.save_error = Some("Language server does not support Rename Symbol".to_string());
            cx.notify();
            return;
        }

        let current_text = editor_state.read(cx).value().to_string();
        let cursor = editor_state.read(cx).cursor();
        let position = workspace_edit::byte_offset_to_utf16_position(&current_text, cursor);
        let fallback_ident =
            word_range_at(&current_text, cursor).map(|r| current_text[r].to_string());

        if prepare_ok
            && let Some(task) =
                self.lsp
                    .prepare_rename(&srv, &rel_path, &current_text, position, cx)
        {
            cx.spawn_in(window, async move |this, cx| {
                let res = task.await;
                let _updated = this.update_in(cx, |this, window, cx| match res {
                    Ok(Some(lsp_types::PrepareRenameResponse::RangeWithPlaceholder {
                        placeholder,
                        ..
                    })) => {
                        this.open_rename_prompt(rel_path, position, placeholder, window, cx);
                    }
                    Ok(Some(lsp_types::PrepareRenameResponse::Range(range))) => {
                        let start = workspace_edit::utf16_position_to_byte_offset(
                            &current_text,
                            range.start,
                        );
                        let end =
                            workspace_edit::utf16_position_to_byte_offset(&current_text, range.end);
                        let name = current_text
                            .get(start.min(end)..start.max(end))
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or(fallback_ident)
                            .unwrap_or_default();
                        this.open_rename_prompt(rel_path, position, name, window, cx);
                    }
                    Ok(Some(lsp_types::PrepareRenameResponse::DefaultBehavior {
                        default_behavior: true,
                    })) => {
                        this.open_rename_prompt(
                            rel_path,
                            position,
                            fallback_ident.unwrap_or_default(),
                            window,
                            cx,
                        );
                    }
                    Ok(Some(lsp_types::PrepareRenameResponse::DefaultBehavior {
                        default_behavior: false,
                    }))
                    | Ok(None) => {
                        this.save_error = Some("Cannot rename symbol at cursor".to_string());
                        cx.notify();
                    }
                    Err(err) => {
                        this.save_error = Some(err);
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }

        let Some(initial) = fallback_ident else {
            self.save_error = Some("No symbol at cursor to rename".to_string());
            cx.notify();
            return;
        };
        self.open_rename_prompt(rel_path, position, initial, window, cx);
    }

    fn open_rename_prompt(
        &mut self,
        rel_path: String,
        position: lsp_types::Position,
        initial_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_error = None;
        let len = initial_name.len();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("New symbol name");
            s.set_value(initial_name, window, cx);
            s.set_selected_range(0..len, cx);
            s
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.commit_rename_prompt(window, cx);
            }
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        self.model.open_rename(
            rel_path,
            position,
            RenamePrompt {
                field: input,
                _sub: sub,
            },
        );
        cx.notify();
    }

    fn commit_rename_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.model.take_rename() else {
            return;
        };
        let new_name = prompt.input.field.read(cx).value().trim().to_string();
        if let Some(tab) = self.model.tab(&prompt.rel_path) {
            tab.buffer
                .editor_state
                .update(cx, |s, cx| s.focus(window, cx));
        }
        if new_name.is_empty() {
            cx.notify();
            return;
        }
        let Some(tab) = self.model.tab(&prompt.rel_path) else {
            cx.notify();
            return;
        };
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            self.save_error = Some("Rename symbol is not supported for this file".to_string());
            cx.notify();
            return;
        };
        let current_text = tab.editor_text(cx);
        let Some(task) = self.lsp.rename(
            &srv,
            &prompt.rel_path,
            &current_text,
            prompt.position,
            &new_name,
            cx,
        ) else {
            self.save_error = Some("Language server does not support Rename Symbol".to_string());
            cx.notify();
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _updated = this.update_in(cx, |this, window, cx| match res {
                Ok(Some(edit)) => {
                    this.apply_workspace_edit(&edit, window, cx).detach();
                }
                Ok(None) => {
                    this.save_error = Some("Language server returned no rename edits".to_string());
                    cx.notify();
                }
                Err(err) => {
                    this.save_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cancel_rename_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(prompt) = self.model.take_rename() else {
            return false;
        };
        if let Some(tab) = self.model.tab(&prompt.rel_path) {
            tab.buffer
                .editor_state
                .update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
        true
    }

    pub(super) fn on_format_document_action(
        &mut self,
        _: &FormatDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        if truncated {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let rel_path = tab.path.clone();
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            return;
        };
        let current_text = editor_state.read(cx).value().to_string();
        let (insert_spaces, tab_size) = self.active_indentation();
        let Some(task) = self.lsp.format_document(
            &srv,
            &rel_path,
            &current_text,
            FormatOptions {
                tab_size: u32::from(tab_size),
                insert_spaces,
            },
            Duration::from_secs(5),
            cx,
        ) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _updated = this.update_in(cx, |this, window, cx| match res {
                Ok(edits) if !edits.is_empty() => {
                    if editor_state.read(cx).value() != current_text {
                        return;
                    }
                    match workspace_edit::coalesce_edits_for_editor(&current_text, &edits) {
                        Ok(Some(single_edit)) => {
                            editor_state.update(cx, |s, cx| {
                                s.apply_lsp_edits(&vec![single_edit], window, cx);
                            });
                        }
                        Ok(None) => {}
                        Err(err) => {
                            this.save_error = Some(err);
                            cx.notify();
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    this.save_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn on_format_selection_action(
        &mut self,
        _: &FormatSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        if truncated {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let rel_path = tab.path.clone();
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            return;
        };
        let (current_text, sel, lsp_range) = {
            let s = editor_state.read(cx);
            let sel = s.selected_range();
            if sel.is_empty() {
                return;
            }
            let rope = s.text();
            let start = rope.offset_to_position(sel.start.min(rope.len()));
            let end = rope.offset_to_position(sel.end.min(rope.len()));
            (
                s.value().to_string(),
                sel,
                lsp_types::Range::new(start, end),
            )
        };
        let _ = sel;
        let (insert_spaces, tab_size) = self.active_indentation();
        let Some(task) = self.lsp.format_range(
            &srv,
            &rel_path,
            &current_text,
            lsp_range,
            FormatOptions {
                tab_size: u32::from(tab_size),
                insert_spaces,
            },
            Duration::from_secs(5),
            cx,
        ) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            let _updated = this.update_in(cx, |this, window, cx| match res {
                Ok(edits) if !edits.is_empty() => {
                    if editor_state.read(cx).value() != current_text {
                        return;
                    }
                    match workspace_edit::coalesce_edits_for_editor(&current_text, &edits) {
                        Ok(Some(single_edit)) => {
                            editor_state.update(cx, |s, cx| {
                                s.apply_lsp_edits(&vec![single_edit], window, cx);
                            });
                        }
                        Ok(None) => {}
                        Err(err) => {
                            this.save_error = Some(err);
                            cx.notify();
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    this.save_error = Some(err);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn on_trigger_signature_help_action(
        &mut self,
        _: &TriggerSignatureHelp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.model.active_path().map(str::to_string) else {
            return;
        };
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary || tab.truncated {
            return;
        }
        let is_retrigger = self.model.signature_help().is_some();
        self.request_signature_help(
            &path,
            SignatureHelpTriggerKind::INVOKED,
            None,
            is_retrigger,
            cx,
        );
    }

    pub(super) fn on_editor_edits(
        &mut self,
        rel_path: &str,
        state: &Entity<EditorState>,
        ev: &InputEditsEvent,
        cx: &mut Context<Self>,
    ) {
        if self.model.active_path() != Some(rel_path) {
            return;
        }
        let Some(tab) = self.model.tab(rel_path) else {
            return;
        };
        if tab.loading || tab.binary || tab.truncated {
            return;
        }
        let srv = self.server_language_for(&tab.effective_language());
        let Some(provider) = srv
            .as_deref()
            .and_then(|s| self.lsp.provider_for(s, rel_path, None))
        else {
            return;
        };
        let caps = provider.capabilities();
        let (cursor, inside_call, char_before) = {
            let s = state.read(cx);
            let cursor = s.cursor();
            let text = s.text();
            let inside = is_inside_call(text, cursor);
            let ch = if cursor > 0 {
                text.slice(0..cursor)
                    .chars()
                    .last()
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            (cursor, inside, ch)
        };

        let typed_closer = ev.edits().iter().any(|(edit, after)| {
            let inserted = after.slice(edit.start_byte..edit.new_end_byte).to_string();
            inserted == ")"
        });
        if (typed_closer || self.model.signature_help().is_some()) && !inside_call {
            if self.model.dismiss_signature_help() {
                cx.notify();
            }
            return;
        }

        if should_trigger_signature_help(&char_before, caps) {
            let is_retrigger = self.model.signature_help().is_some();
            self.request_signature_help(
                rel_path,
                SignatureHelpTriggerKind::TRIGGER_CHARACTER,
                Some(&char_before),
                is_retrigger,
                cx,
            );
        } else {
            self.model.follow_signature_cursor(rel_path, cursor);
        }
    }

    fn request_signature_help(
        &mut self,
        rel_path: &str,
        trigger_kind: SignatureHelpTriggerKind,
        trigger_character: Option<&str>,
        is_retrigger: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.model.tab(rel_path) else {
            return;
        };
        let Some(srv) = self.server_language_for(&tab.effective_language()) else {
            return;
        };
        let Some(provider) = self.lsp.provider_for(&srv, rel_path, None) else {
            return;
        };
        if !provider.capabilities().signature_help_provider {
            return;
        }
        let (text, cursor) = {
            let s = tab.buffer.editor_state.read(cx);
            (s.text().clone(), s.cursor())
        };
        let active_help = self.model.signature_help().map(|s| &s.help);
        let task = provider.signature_help(
            &text,
            cursor,
            &SignatureHelpRequest {
                trigger_kind,
                trigger_character,
                is_retrigger,
                active_signature_help: active_help,
            },
            cx,
        );
        let seq = self.model.begin_signature_request();
        let path = rel_path.to_string();
        self._signature_help_task = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _updated = this.update(cx, |view, cx| {
                let help = result.ok().flatten();
                if view.model.receive_signature_help(seq, &path, cursor, help) {
                    cx.notify();
                }
            });
        });
    }

    pub(super) fn cycle_signature_overload(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.model.cycle_signature_overload(delta) {
            cx.notify();
        }
    }
}
