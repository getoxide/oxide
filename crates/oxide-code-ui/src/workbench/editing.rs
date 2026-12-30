//! Keyboard handling and text edits on the focused editor.

use super::*;

impl CodeWorkbenchView {
    pub(super) fn on_quick_open_action(
        &mut self,
        _: &QuickOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_quick_open(window, cx);
    }

    pub(super) fn on_find_in_file_action(
        &mut self,
        _: &FindInFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reveal_active_editor(window, cx) {
            return;
        }
        if let Some(tab) = self.active_tab() {
            tab.buffer
                .editor_state
                .update(cx, |s, cx| s.open_search(false, cx));
        }
    }

    pub(super) fn on_find_and_replace_action(
        &mut self,
        _: &FindAndReplace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reveal_active_editor(window, cx) {
            return;
        }
        if let Some(tab) = self.active_tab() {
            tab.buffer
                .editor_state
                .update(cx, |s, cx| s.open_search(true, cx));
        }
    }

    fn try_confirm_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(tab) = self.active_tab()
            && tab
                .buffer
                .editor_state
                .read(cx)
                .completion_menu_state()
                .open
        {
            return tab.buffer.editor_state.update(cx, |s, cx| {
                s.route_overlay_action(
                    Box::new(Enter {
                        secondary: false,
                        shift: false,
                    }),
                    window,
                    cx,
                )
            });
        }
        false
    }

    pub(super) fn on_capture_enter(
        &mut self,
        action: &Enter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !Enter::is_primary(action) {
            return;
        }
        if self.try_confirm_completion(window, cx) {
            cx.stop_propagation();
            return;
        }
        let smart_indent = matches!(
            self.settings.auto_indent,
            AutoIndentOption::Brackets | AutoIndentOption::Advanced | AutoIndentOption::Full
        );
        if !smart_indent {
            return;
        }
        let Some((lang, active_path)) = self
            .active_tab()
            .map(|t| (t.effective_language(), t.path.clone()))
        else {
            return;
        };
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        if truncated {
            return;
        }
        let tab_size = usize::from(self.settings.tab_size);
        let insert_spaces = self.settings.insert_spaces;
        let handled = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() || !state.selected_range().is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let cursor = state.cursor();
            let Some(edit) = compute_html_enter_between_tags(
                &text,
                cursor,
                &lang,
                &active_path,
                tab_size,
                insert_spaces,
            ) else {
                return false;
            };
            state.set_selected_range(cursor..cursor, cx);
            let utf16 = byte_range_to_utf16(&text, edit.byte_range);
            state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
            state.set_selected_range(edit.new_selection, cx);
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }

    fn try_advance_snippet(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return false;
        };
        if truncated {
            return false;
        }
        let sel = editor_state.read(cx).selected_range();
        let Some(tab) = self.model.active_tab_mut() else {
            return false;
        };
        let Some(mut session) = tab.buffer.snippet_session.take() else {
            return false;
        };
        if !session.contains_selection(&sel) {
            return false;
        }
        let (next_sel, keep) = session.advance();
        if keep {
            tab.buffer.snippet_session = Some(session);
        }
        editor_state.update(cx, |s, cx| s.set_selected_range(next_sel, cx));
        true
    }

    fn try_retreat_snippet(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return false;
        };
        if truncated {
            return false;
        }
        let sel = editor_state.read(cx).selected_range();
        let Some(tab) = self.model.active_tab_mut() else {
            return false;
        };
        let Some(session) = tab.buffer.snippet_session.as_mut() else {
            return false;
        };
        if !session.contains_selection(&sel) {
            tab.buffer.snippet_session = None;
            return false;
        }
        let prev_sel = session.retreat();
        editor_state.update(cx, |s, cx| s.set_selected_range(prev_sel, cx));
        true
    }

    fn try_cancel_snippet(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            return false;
        };
        if editor_state.read(cx).completion_menu_state().open {
            return false;
        }
        let Some(tab) = self.model.active_tab_mut() else {
            return false;
        };
        if tab.buffer.snippet_session.take().is_some() {
            let cursor = editor_state.read(cx).cursor();
            editor_state.update(cx, |s, cx| s.set_selected_range(cursor..cursor, cx));
            return true;
        }
        false
    }

    pub(super) fn on_capture_indent_inline(
        &mut self,
        _: &IndentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_confirm_completion(window, cx) || self.try_advance_snippet(window, cx) {
            cx.stop_propagation();
        }
    }

    pub(super) fn on_capture_outdent_inline(
        &mut self,
        _: &OutdentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_retreat_snippet(window, cx) {
            cx.stop_propagation();
        }
    }

    pub(super) fn on_capture_escape(
        &mut self,
        _: &InputEscape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dismissed_diag = self.dismiss_diagnostic_hover(cx);
        if self.cancel_rename_prompt(window, cx)
            || self.try_cancel_snippet(window, cx)
            || dismissed_diag
        {
            cx.stop_propagation();
        }
    }

    pub(super) fn on_capture_copy(
        &mut self,
        _: &InputCopy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        let state = editor_state.read(cx);
        let selections: Vec<Range<usize>> =
            state.selections().into_iter().map(|(r, _)| r).collect();
        if selections.iter().any(|r| !r.is_empty()) {
            self.model.clear_line_copy();
            return;
        }
        let text = state.value().to_string();
        let Some(edit) = compute_line_copy(&text, &selections) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(edit.clipboard_text.clone()));
        self.model.record_line_copy(edit.clipboard_text);
        cx.stop_propagation();
    }

    pub(super) fn on_capture_cut(
        &mut self,
        _: &InputCut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        let (selections, is_editable) = {
            let state = editor_state.read(cx);
            let sels: Vec<Range<usize>> = state.selections().into_iter().map(|(r, _)| r).collect();
            (sels, state.is_editable())
        };
        if selections.iter().any(|r| !r.is_empty()) {
            if !truncated && is_editable {
                self.model.clear_line_copy();
            }
            return;
        }
        // In read-only or truncated files, ignore empty-selection Cut without modifying
        // the buffer or clipboard.
        if truncated || !is_editable {
            cx.stop_propagation();
            return;
        }
        let mut in_ime = false;
        let clipboard_text = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() {
                in_ime = true;
                return None;
            }
            let text = state.value().to_string();
            let edit = compute_line_cut(&text, &selections)?;
            cx.write_to_clipboard(ClipboardItem::new_string(edit.clipboard_text.clone()));
            state.begin_undo_group();
            for range in edit.delete_ranges.iter().rev() {
                let utf16 = byte_range_to_utf16(&text, range.clone());
                state.replace_text_in_range(Some(utf16), "", window, cx);
            }
            let new_selections: Vec<(Range<usize>, bool)> = edit
                .new_selections
                .into_iter()
                .map(|r| (r, false))
                .collect();
            state.set_selections(new_selections, cx);
            state.end_undo_group();
            Some(edit.clipboard_text)
        });
        if in_ime {
            return;
        }
        if let Some(text) = clipboard_text {
            self.model.record_line_copy(text);
        }
        cx.stop_propagation();
    }

    pub(super) fn on_capture_paste(
        &mut self,
        _: &InputPaste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        if truncated {
            return;
        }
        let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if !self.model.is_line_copy(&pasted) {
            return;
        }
        let handled = editor_state.update(cx, |state, cx| {
            if !state.is_editable() || state.marked_text_range(window, cx).is_some() {
                return false;
            }
            let selections: Vec<Range<usize>> =
                state.selections().into_iter().map(|(r, _)| r).collect();
            if selections.iter().any(|r| !r.is_empty()) {
                return false;
            }
            let text = state.value().to_string();
            let Some(edit) = compute_line_paste(&text, &selections, &pasted) else {
                return false;
            };
            state.begin_undo_group();
            for (offset, insert_text) in edit.insertions.iter().rev() {
                let utf16 = byte_range_to_utf16(&text, *offset..*offset);
                state.replace_text_in_range(Some(utf16), insert_text, window, cx);
            }
            let new_selections: Vec<(Range<usize>, bool)> = edit
                .new_selections
                .into_iter()
                .map(|r| (r, false))
                .collect();
            state.set_selections(new_selections, cx);
            state.end_undo_group();
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }

    pub(super) fn on_capture_move_home(
        &mut self,
        _: &MoveHome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_smart_home(false, window, cx);
    }

    pub(super) fn on_capture_select_to_start_of_line(
        &mut self,
        _: &SelectToStartOfLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_smart_home(true, window, cx);
    }

    fn apply_smart_home(&mut self, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((editor_state, _truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        let word_wrap = self.settings.word_wrap != WordWrapOption::Off;
        let handled = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() {
                return false;
            }
            let selections = state.selections();
            if selections.is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let visual_line_starts: Vec<Option<usize>> = if word_wrap {
                let display_map = state.display_map();
                selections
                    .iter()
                    .map(|(range, reversed)| {
                        let cursor = if *reversed { range.start } else { range.end };
                        let display_row = display_map.offset_to_display_row(cursor, false);
                        if display_map.is_spacer_row(display_row) {
                            return None;
                        }
                        let buf_line = display_map.display_row_to_buffer_line(display_row);
                        if display_map.visible_wrap_row_count_for_buffer_line(buf_line) <= 1 {
                            return None;
                        }
                        Some(display_map.display_row_column_to_offset(display_row, 0))
                    })
                    .collect()
            } else {
                vec![None; selections.len()]
            };
            let next_selections =
                compute_smart_home_selections(&text, &selections, extend, &visual_line_starts);
            state.set_selections(next_selections, cx);
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }

    /// Returns the active tab's `EditorState` and `truncated` flag iff that editor
    /// currently holds window focus (never matching Quick Open or search inputs).
    pub(super) fn active_focused_editor(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(Entity<EditorState>, bool)> {
        let tab = self.active_tab()?;
        if !tab.has_text_buffer() || tab.view_mode == FileViewMode::Preview {
            return None;
        }
        if !tab
            .buffer
            .editor_state
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return None;
        }
        Some((tab.buffer.editor_state.clone(), tab.truncated))
    }

    /// Runs `f` on the active focused editor when it is editable and not in IME
    /// composition. If any guard fails or `f` returns `false`, propagates the action
    /// so GPUI falls through to `gpui-kit`'s standard `Input` bindings.
    fn with_intercepted_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(
            &mut EditorState,
            &CodeEditorSettings,
            &mut Window,
            &mut Context<EditorState>,
        ) -> bool,
    ) {
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        if truncated {
            cx.propagate();
            return;
        }
        let mut settings = self.settings.clone();
        if let Some(tab) = self.active_tab() {
            settings.insert_spaces = tab.insert_spaces;
            settings.tab_size = tab.tab_size;
        }
        let handled = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() {
                return false;
            }
            f(state, &settings, window, cx)
        });
        if !handled {
            cx.propagate();
        }
    }

    pub(super) fn on_editor_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &ev.keystroke.modifiers;
        if mods.platform || mods.function || (mods.control && !mods.alt) {
            return;
        }
        let Some(key_char) = ev.keystroke.key_char.as_deref() else {
            return;
        };
        if key_char.is_empty() || key_char.chars().any(char::is_control) {
            return;
        }
        let Some((lang, active_path)) = self
            .active_tab()
            .map(|t| (t.effective_language(), t.path.clone()))
        else {
            return;
        };
        let Some((editor_state, truncated)) = self.active_focused_editor(window, cx) else {
            return;
        };
        if truncated {
            return;
        }
        let settings = self.settings.clone();
        let auto_close = settings.auto_closing_brackets || settings.auto_closing_quotes;
        let smart_indent = matches!(
            settings.auto_indent,
            AutoIndentOption::Brackets | AutoIndentOption::Advanced | AutoIndentOption::Full
        );

        let (handled, dismiss_signature_help) = editor_state.update(cx, |state, cx| {
            if state.marked_text_range(window, cx).is_some() {
                return (false, false);
            }
            let orig_sel = state.selected_range();

            // 1. Surround selection with matching bracket/quote pair.
            if !orig_sel.is_empty()
                && let Some((open, close)) = surround_pair_for(key_char)
            {
                let enabled = if matches!(key_char, "(" | "[" | "{") {
                    settings.auto_closing_brackets
                } else {
                    settings.auto_closing_quotes
                };
                if !enabled {
                    return (false, false);
                }
                let text = state.value().to_string();
                let was_reversed = state.is_selection_reversed();
                let Some(edit) = compute_surround_edit(&text, orig_sel.clone(), open, close) else {
                    return (false, false);
                };
                state.set_selected_range_with_direction(orig_sel, was_reversed, cx);
                let utf16 = byte_range_to_utf16(&text, edit.byte_range);
                state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
                state.set_selected_range_with_direction(edit.new_selection, was_reversed, cx);
                return (true, false);
            }

            if !orig_sel.is_empty() {
                return (false, false);
            }

            // 2. When one auto-closing category is disabled while the other is enabled,
            //    insert the disabled category verbatim without gpui-kit pairing.
            let is_disabled_bracket =
                !settings.auto_closing_brackets && matches!(key_char, "(" | "[" | "{");
            let is_disabled_quote =
                !settings.auto_closing_quotes && matches!(key_char, "\"" | "'" | "`");
            if auto_close && (is_disabled_bracket || is_disabled_quote) {
                state.set_auto_close(false, window, cx);
                state.replace_text_in_range(None, key_char, window, cx);
                state.set_auto_close(true, window, cx);
                return (true, false);
            }

            // 3. Rust lifetime single-quote guard (`&'a`, `<'static>`, `T: 'a`, etc.).
            if lang == "rust" && key_char == "'" && settings.auto_closing_quotes {
                let text = state.value().to_string();
                let cursor = state.cursor();
                if is_rust_lifetime_context(&text, cursor) && !text[cursor..].starts_with('\'') {
                    state.set_auto_close(false, window, cx);
                    state.replace_text_in_range(None, "'", window, cx);
                    state.set_auto_close(auto_close, window, cx);
                    return (true, false);
                }
            }

            // 4. HTML / JSX tag auto-closing when typing `>`.
            if key_char == ">" && settings.auto_closing_brackets {
                let text = state.value().to_string();
                let cursor = state.cursor();
                if let Some(edit) = compute_html_auto_close_tag(&text, cursor, &lang, &active_path)
                {
                    state.set_selected_range(cursor..cursor, cx);
                    let utf16 = byte_range_to_utf16(&text, edit.byte_range);
                    state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
                    state.set_selected_range(edit.new_selection, cx);
                    return (true, false);
                }
            }

            // 4b. Work around gpui-base 1.2.0 `skip_over_target` returning early
            //     without scheduling a signature-help refresh when overtyping `)`.
            if auto_close
                && key_char == ")"
                && state.signature_help().is_some()
                && state.text().slice(state.cursor()..).chars().next() == Some(')')
            {
                let next = state.cursor() + 1;
                state.set_selected_range(next..next, cx);
                if crate::lsp::is_inside_call(state.text(), next) {
                    state.show_signature_help(window, cx);
                    return (true, false);
                }
                return (true, true);
            }

            // 5. Electric closing-delimiter outdent (`}`, `]`, `)`).
            if smart_indent
                && key_char.len() == 1
                && let Some(closer) = key_char
                    .chars()
                    .next()
                    .filter(|c| matches!(c, '}' | ']' | ')'))
            {
                let text = state.value().to_string();
                let cursor = state.cursor();
                if text[cursor..].starts_with(closer) {
                    return (false, false);
                }
                if let Some(edit) =
                    compute_electric_outdent(&text, cursor, closer, usize::from(settings.tab_size))
                {
                    state.set_selected_range(cursor..cursor, cx);
                    let utf16 = byte_range_to_utf16(&text, edit.byte_range);
                    state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
                    state.set_selected_range(edit.new_selection, cx);
                    return (true, false);
                }
            }

            (false, false)
        });

        if dismiss_signature_help {
            window.dispatch_action(Box::new(InputEscape), cx);
        }

        if handled {
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(super) fn on_code_backspace_action(
        &mut self,
        _: &CodeBackspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            if !settings.insert_spaces || !state.selected_range().is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let cursor = state.cursor();
            let Some(range) =
                soft_tab_backspace_range(&text, cursor, usize::from(settings.tab_size))
            else {
                return false;
            };
            // Wrap in an undo group so soft-tab Backspace is a single atomic undo step.
            state.begin_undo_group();
            state.set_selected_range(cursor..cursor, cx);
            let utf16 = byte_range_to_utf16(&text, range);
            state.replace_text_in_range(Some(utf16), "", window, cx);
            state.end_undo_group();
            true
        });
    }

    pub(super) fn on_code_indent_action(
        &mut self,
        _: &CodeIndent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_confirm_completion(window, cx) || self.try_advance_snippet(window, cx) {
            cx.stop_propagation();
            return;
        }
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            if !settings.insert_spaces || !state.selected_range().is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let cursor = state.cursor();
            let Some(spaces) = aligned_tab_spaces(&text, cursor, usize::from(settings.tab_size))
            else {
                return false;
            };
            state.begin_undo_group();
            state.set_selected_range(cursor..cursor, cx);
            let utf16 = byte_range_to_utf16(&text, cursor..cursor);
            let indent = " ".repeat(spaces);
            state.replace_text_in_range(Some(utf16), &indent, window, cx);
            state.end_undo_group();
            true
        });
    }

    pub(super) fn on_code_outdent_action(
        &mut self,
        _: &CodeOutdent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.try_retreat_snippet(window, cx) {
            cx.stop_propagation();
            return;
        }
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            let text = state.value().to_string();
            let orig_sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            let Some(edit) = compute_outdent(
                &text,
                orig_sel.clone(),
                usize::from(settings.tab_size),
                settings.insert_spaces,
            ) else {
                // Return true so we don't redundantly fall through to OutdentInline (also a no-op).
                return true;
            };
            state.begin_undo_group();
            state.set_selected_range_with_direction(orig_sel, was_reversed, cx);
            let utf16 = byte_range_to_utf16(&text, edit.byte_range);
            state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
            state.set_selected_range_with_direction(edit.new_selection, was_reversed, cx);
            state.end_undo_group();
            true
        });
    }

    fn apply_atomic_text_edit(
        state: &mut EditorState,
        text: &str,
        edit: TextEdit,
        was_reversed: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let orig_sel = state.selected_range();
        state.begin_undo_group();
        state.set_selected_range_with_direction(orig_sel, was_reversed, cx);
        let utf16 = byte_range_to_utf16(text, edit.byte_range);
        state.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
        state.set_selected_range_with_direction(edit.new_selection, was_reversed, cx);
        state.end_undo_group();
    }

    pub(super) fn with_focused_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut EditorState, &mut Window, &mut Context<EditorState>),
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        editor_state.update(cx, |state, cx| {
            f(state, window, cx);
        });
    }

    pub(super) fn on_toggle_line_comment_action(
        &mut self,
        _: &ToggleLineComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            let Some(edit) = compute_toggle_line_comment(&text, sel, &lang) else {
                return true;
            };
            Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            true
        });
    }

    pub(super) fn on_toggle_block_comment_action(
        &mut self,
        _: &ToggleBlockComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            let Some(edit) = compute_toggle_block_comment(&text, sel, &lang) else {
                return true;
            };
            Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            true
        });
    }

    pub(super) fn on_move_line_up_action(
        &mut self,
        _: &MoveLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_move_lines_up(&text, sel) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    pub(super) fn on_move_line_down_action(
        &mut self,
        _: &MoveLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_move_lines_down(&text, sel) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    pub(super) fn on_duplicate_line_up_action(
        &mut self,
        _: &DuplicateLineUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_duplicate_lines(&text, sel, false) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    pub(super) fn on_duplicate_line_down_action(
        &mut self,
        _: &DuplicateLineDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_duplicate_lines(&text, sel, true) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    pub(super) fn on_delete_line_action(
        &mut self,
        _: &DeleteLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            if let Some(edit) = compute_delete_lines(&text, sel) {
                Self::apply_atomic_text_edit(state, &text, edit, false, window, cx);
            }
            true
        });
    }

    pub(super) fn on_insert_line_below_action(
        &mut self,
        _: &InsertLineBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            let text = state.value().to_string();
            let cursor = state.cursor();
            let auto_indent = settings.auto_indent != AutoIndentOption::None;
            let edit = compute_insert_line_below(
                &text,
                cursor,
                &lang,
                usize::from(settings.tab_size),
                settings.insert_spaces,
                auto_indent,
            );
            Self::apply_atomic_text_edit(state, &text, edit, false, window, cx);
            true
        });
    }

    pub(super) fn on_insert_line_above_action(
        &mut self,
        _: &InsertLineAbove,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        self.with_intercepted_editor(window, cx, |state, settings, window, cx| {
            let text = state.value().to_string();
            let cursor = state.cursor();
            let auto_indent = settings.auto_indent != AutoIndentOption::None;
            let edit = compute_insert_line_above(
                &text,
                cursor,
                &lang,
                usize::from(settings.tab_size),
                settings.insert_spaces,
                auto_indent,
            );
            Self::apply_atomic_text_edit(state, &text, edit, false, window, cx);
            true
        });
    }

    pub(super) fn on_select_line_action(
        &mut self,
        _: &SelectLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        let prev = editor_state.read(cx).selections();
        if let Some(tab) = self.active_tab_mut() {
            tab.buffer.cursor_history.push(prev.clone());
        }
        editor_state.update(cx, |state, cx| {
            let text = state.value().to_string();
            let next: Vec<(Range<usize>, bool)> = prev
                .into_iter()
                .map(|(r, _)| (compute_select_line(&text, r), false))
                .collect();
            if !next.is_empty() {
                state.set_selections(next, cx);
            }
        });
    }

    pub(super) fn on_join_lines_action(
        &mut self,
        _: &JoinLines,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            if let Some(edit) = compute_join_lines(&text, sel) {
                Self::apply_atomic_text_edit(state, &text, edit, false, window, cx);
            }
            true
        });
    }

    pub(super) fn on_expand_selection_action(
        &mut self,
        _: &ExpandSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lang) = self.active_tab().map(EditorTab::effective_language) else {
            cx.propagate();
            return;
        };
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        let prev = editor_state.read(cx).selections();
        let next = {
            let state = editor_state.read(cx);
            let text = state.value().to_string();
            prev.iter()
                .map(|(r, _)| (compute_expand_selection(&text, r.clone(), &lang), false))
                .collect::<Vec<_>>()
        };
        if next != prev {
            if let Some(tab) = self.active_tab_mut() {
                tab.buffer.expand_history.push(prev.clone());
                tab.buffer.cursor_history.push(prev);
            }
            editor_state.update(cx, |state, cx| {
                state.set_selections(next, cx);
            });
        }
    }

    pub(super) fn on_shrink_selection_action(
        &mut self,
        _: &ShrinkSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        let restored = self
            .active_tab_mut()
            .and_then(|tab| tab.buffer.expand_history.pop());
        if let Some(prev) = restored {
            editor_state.update(cx, |state, cx| {
                state.set_selections(prev, cx);
            });
        }
    }

    pub(super) fn on_add_cursor_above_action(
        &mut self,
        _: &AddCursorAbove,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_cursor_vertical(-1, window, cx);
    }

    pub(super) fn on_add_cursor_below_action(
        &mut self,
        _: &AddCursorBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_cursor_vertical(1, window, cx);
    }

    fn add_cursor_vertical(
        &mut self,
        direction: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        let prev = editor_state.read(cx).selections();
        let next = {
            let state = editor_state.read(cx);
            let text = state.value().to_string();
            compute_add_cursor_vertical(&text, &prev, direction)
        };
        if next != prev {
            if let Some(tab) = self.active_tab_mut() {
                tab.buffer.cursor_history.push(prev);
            }
            editor_state.update(cx, |state, cx| {
                state.set_selections(next, cx);
            });
        }
    }

    pub(super) fn on_undo_cursor_action(
        &mut self,
        _: &UndoCursor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        let restored = self
            .active_tab_mut()
            .and_then(|tab| tab.buffer.cursor_history.pop());
        if let Some(prev) = restored {
            editor_state.update(cx, |state, cx| {
                state.set_selections(prev, cx);
            });
        }
    }

    pub(super) fn on_sort_lines_ascending_action(
        &mut self,
        _: &SortLinesAscending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sort_lines(false, window, cx);
    }

    pub(super) fn on_sort_lines_descending_action(
        &mut self,
        _: &SortLinesDescending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sort_lines(true, window, cx);
    }

    fn sort_lines(&mut self, descending: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.with_intercepted_editor(window, cx, |state, _, window, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let was_reversed = state.is_selection_reversed();
            if let Some(edit) = compute_sort_lines(&text, sel, descending) {
                Self::apply_atomic_text_edit(state, &text, edit, was_reversed, window, cx);
            }
            true
        });
    }

    pub(super) fn on_select_next_occurrence_action(
        &mut self,
        _: &SelectNextOccurrence,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        let prev = editor_state.read(cx).selections();
        let changed = editor_state.update(cx, |state, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            if sel.is_empty() {
                if let Some(range) = word_range_at(&text, state.cursor()) {
                    state.set_selected_range(range, cx);
                    return true;
                }
                return false;
            }
            let existing = state.selections();
            let needle = &text[sel.clone()];
            let matches = all_occurrences(&text, needle);
            let last_end = existing.iter().map(|(r, _)| r.end).max().unwrap_or(sel.end);
            let next = matches
                .iter()
                .find(|m| m.start >= last_end && !existing.iter().any(|(r, _)| r == *m))
                .or_else(|| {
                    matches
                        .iter()
                        .find(|m| !existing.iter().any(|(r, _)| r == *m))
                })
                .cloned();
            if let Some(next) = next {
                state.add_selection(next, cx);
                true
            } else {
                false
            }
        });
        if changed && let Some(tab) = self.active_tab_mut() {
            tab.buffer.cursor_history.push(prev);
        }
    }

    pub(super) fn on_select_all_occurrences_action(
        &mut self,
        _: &SelectAllOccurrences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((editor_state, _)) = self.active_focused_editor(window, cx) else {
            cx.propagate();
            return;
        };
        let prev = editor_state.read(cx).selections();
        let changed = editor_state.update(cx, |state, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let target = if sel.is_empty() {
                word_range_at(&text, state.cursor())
            } else {
                Some(sel)
            };
            let Some(range) = target else {
                return false;
            };
            let matches = all_occurrences(&text, &text[range]);
            if !matches.is_empty() {
                let selections: Vec<(Range<usize>, bool)> =
                    matches.into_iter().map(|r| (r, false)).collect();
                state.set_selections(selections, cx);
                true
            } else {
                false
            }
        });
        if changed && let Some(tab) = self.active_tab_mut() {
            tab.buffer.cursor_history.push(prev);
        }
    }

    pub(super) fn on_fold_action(&mut self, _: &Fold, window: &mut Window, cx: &mut Context<Self>) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            let line = state.cursor_position().line as usize;
            let candidate = state
                .fold_candidates()
                .iter()
                .filter(|c| c.start_line <= line && line <= c.end_line)
                .min_by_key(|c| c.end_line.saturating_sub(c.start_line))
                .map(|c| c.start_line);
            if let Some(start_line) = candidate {
                state.set_folded(start_line, true, cx);
            }
        });
    }

    pub(super) fn on_unfold_action(
        &mut self,
        _: &Unfold,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            let line = state.cursor_position().line as usize;
            state.unfold_at(EditorPosition::new(line as u32, 0), cx);
            let boundary_starts: Vec<usize> = state
                .fold_candidates()
                .iter()
                .filter(|c| c.start_line == line || c.end_line == line)
                .map(|c| c.start_line)
                .collect();
            for start_line in boundary_starts {
                state.set_folded(start_line, false, cx);
            }
        });
    }

    pub(super) fn on_fold_all_action(
        &mut self,
        _: &FoldAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            state.fold_all(cx);
        });
    }

    pub(super) fn on_unfold_all_action(
        &mut self,
        _: &UnfoldAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_focused_editor(window, cx, |state, _, cx| {
            state.unfold_all(cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::component::input::Undo as InputUndo;
    use gpui_kit::test::TestWindowExt as _;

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

        // Focus the active editor so capture_action guards match real keyboard focus.
        view.update_in(&mut window, |v, win, cx| {
            if let Some(tab) = v.active_tab() {
                let fh = tab.buffer.editor_state.read(cx).focus_handle(cx);
                win.focus(&fh, cx);
            }
        });
        window.update(|win, cx| win.render_frame(cx));

        (window, view, temp)
    }

    #[gpui_kit::test]
    async fn empty_selection_copy_cut_undo_and_line_wise_paste(cx: &mut gpui_kit::TestAppContext) {
        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/main.rs", "alpha\nbeta\ngamma");

        // Place empty cursor inside "beta" (col 2, byte 8).
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(8..8, cx));
        });

        // Empty-selection Copy copies full line including LF.
        window.dispatch_action(InputCopy);
        window.update(|_win, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("beta\n")
            );
        });

        // Move cursor to "gamma" col 2 (byte 13) and line-wise Paste inserts above "gamma".
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(13..13, cx));
        });
        window.dispatch_action(InputPaste);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "alpha\nbeta\nbeta\ngamma");
            // Cursor preserved at col 2 on "gamma" (13 + 5 = 18).
            assert_eq!(es.selected_range(), 18..18);
        });

        // Paste over a non-empty selection replaces the selected text normally.
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(0..5, cx));
        });
        window.dispatch_action(InputPaste);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "beta\n\nbeta\nbeta\ngamma");
        });

        // Reset to clean content and test atomic empty-selection Cut + Undo.
        view.update_in(&mut window, |v, win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| {
                s.set_value("alpha\nbeta\ngamma", win, cx);
                s.set_selected_range(8..8, cx);
            });
        });
        window.dispatch_action(InputCut);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "alpha\ngamma");
            assert_eq!(es.selected_range(), 6..6);
        });
        window.update(|_win, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("beta\n")
            );
        });

        // Single Undo restores both the line and the cursor.
        window.dispatch_action(InputUndo);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "alpha\nbeta\ngamma");
            assert_eq!(es.selected_range(), 8..8);
        });
    }

    #[gpui_kit::test]
    async fn normal_clipboard_paste_is_unaffected(cx: &mut gpui_kit::TestAppContext) {
        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/notes.txt", "alpha\nbeta\n");

        window.update(|_win, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("INLINE\n".to_string()));
        });
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(8..8, cx));
        });
        window.dispatch_action(InputPaste);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "alpha\nbeINLINE\nta\n");
        });
    }

    #[gpui_kit::test]
    async fn multi_cursor_empty_selection_copy_and_cut_deduplicate(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/multi.txt", "one\ntwo\nthree\nfour");

        // Two cursors on line 1 ("two"), one on line 3 ("four").
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| {
                s.set_selections(vec![(16..16, false), (5..5, false), (6..6, false)], cx);
            });
        });

        window.dispatch_action(InputCopy);
        window.update(|_win, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("two\nfour\n")
            );
        });

        window.dispatch_action(InputCut);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "one\nthree");
        });

        // Single Undo restores all cut lines.
        window.dispatch_action(InputUndo);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "one\ntwo\nthree\nfour");
        });
    }

    #[gpui_kit::test]
    async fn truncated_readonly_file_allows_line_copy_and_ignores_cut(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/big.txt", "first\nsecond\n");

        // Mark tab truncated (renders Editor with .readonly(true)) and seed clipboard.
        view.update_in(&mut window, |v, _win, cx| {
            if let Some(tab) = v.active_tab_mut() {
                tab.truncated = true;
            }
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(2..2, cx));
            cx.write_to_clipboard(ClipboardItem::new_string("SENTINEL".to_string()));
        });
        window.update(|win, cx| win.render_frame(cx));

        // Cut is ignored: buffer and clipboard remain untouched.
        window.dispatch_action(InputCut);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "first\nsecond\n");
        });
        window.update(|_win, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("SENTINEL")
            );
        });

        // Copy still copies the full line including its line ending.
        window.dispatch_action(InputCopy);
        window.update(|_win, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                Some("first\n")
            );
        });
    }

    #[gpui_kit::test]
    async fn empty_selection_copy_and_paste_preserve_crlf(cx: &mut gpui_kit::TestAppContext) {
        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/win.txt", "alpha\r\nbeta\r\ngamma");

        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(9..9, cx));
        });
        window.dispatch_action(InputCopy);
        window.update(|_win, cx| {
            let copied = cx.read_from_clipboard().and_then(|c| c.text());
            assert_eq!(copied.as_deref(), Some("beta\r\n"));
        });
    }

    #[gpui_kit::test]
    async fn smart_home_and_end_toggle_indentation_and_stay_on_line(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::component::input::{MoveEnd, MoveToEnd, MoveToStart};

        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/main.rs", "fn a() {\n    let x = 1;\n}\n");
        let line_start = 9;
        let first_non_ws = 13;
        let line_end = 23;

        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(18..18, cx));
        });

        // First Home goes to first non-whitespace char (never doc offset 0).
        window.dispatch_action(MoveHome);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), first_non_ws..first_non_ws);
        });

        // Second Home toggles to column 0 of the current line.
        window.dispatch_action(MoveHome);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), line_start..line_start);
        });

        // Third Home toggles back to first non-whitespace char.
        window.dispatch_action(MoveHome);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), first_non_ws..first_non_ws);
        });

        // End stays on the current line (never jumps to doc end).
        window.dispatch_action(MoveEnd);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), line_end..line_end);
        });

        // Document start / end actions still reach offset 0 and text.len().
        let doc_len = view.read_with(&window, |v, cx| {
            v.active_tab()
                .unwrap()
                .buffer
                .editor_state
                .read(cx)
                .value()
                .len()
        });
        window.dispatch_action(MoveToStart);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), 0..0);
        });
        window.dispatch_action(MoveToEnd);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), doc_len..doc_len);
        });
    }

    #[gpui_kit::test]
    async fn shift_home_and_end_extend_and_shrink_single_and_multiple_cursors(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::component::input::SelectToEndOfLine;

        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/multi.rs", "  alpha\n    beta\n");

        // Single cursor Shift+Home toggles between first non-ws (2) and col 0 (0).
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(7..7, cx));
        });
        window.dispatch_action(SelectToStartOfLine);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selections(), vec![(2..7, true)]);
        });
        window.dispatch_action(SelectToStartOfLine);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selections(), vec![(0..7, true)]);
        });
        window.dispatch_action(SelectToStartOfLine);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selections(), vec![(2..7, true)]);
        });

        // Multiple cursors: Shift+Home extends both selections with Smart Home.
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| {
                s.set_selections(vec![(7..7, false), (16..16, false)], cx);
            });
        });
        window.dispatch_action(SelectToStartOfLine);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selections(), vec![(2..7, true), (12..16, true)]);
        });

        // Multiple cursors: Shift+End selects to end of each respective line.
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| {
                s.set_selections(vec![(4..4, false), (13..13, false)], cx);
            });
        });
        window.dispatch_action(SelectToEndOfLine);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selections(), vec![(4..7, false), (13..16, false)]);
        });
    }

    #[gpui_kit::test]
    async fn vscode_editing_commands_support_atomic_undo_and_cursor_history(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (mut window, view, _temp) =
            open_workbench_with_file(cx, "src/edit.rs", "cherry\napple\nbanana\n");

        // Sort Lines Ascending + single Undo.
        window.dispatch_action(SortLinesAscending);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "apple\nbanana\ncherry\n");
        });
        window.dispatch_action(InputUndo);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "cherry\napple\nbanana\n");
        });

        // Sort Lines Descending.
        window.dispatch_action(SortLinesDescending);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "cherry\nbanana\napple\n");
        });

        // Select Line + repeat extends selection.
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(2..2, cx));
        });
        window.dispatch_action(SelectLine);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), 0..7);
        });
        window.dispatch_action(SelectLine);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), 0..14);
        });

        // UndoCursor steps back to first line selection.
        window.dispatch_action(UndoCursor);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), 0..7);
        });

        // Insert Line Above + single Undo.
        view.update_in(&mut window, |v, win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| {
                s.set_value("fn f() {\n    let a = 1;\n}\n", win, cx);
                s.set_selected_range(15..15, cx);
            });
        });
        window.dispatch_action(InsertLineAbove);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "fn f() {\n    \n    let a = 1;\n}\n");
        });
        window.dispatch_action(InputUndo);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "fn f() {\n    let a = 1;\n}\n");
        });

        // Join Lines + single Undo.
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(0..0, cx));
        });
        window.dispatch_action(JoinLines);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "fn f() { let a = 1;\n}\n");
        });
        window.dispatch_action(InputUndo);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.value(), "fn f() {\n    let a = 1;\n}\n");
        });

        // AddCursorBelow + UndoCursor.
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(2..2, cx));
        });
        window.dispatch_action(AddCursorBelow);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selections().len(), 2);
        });
        window.dispatch_action(UndoCursor);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selections(), vec![(2..2, false)]);
        });

        // ExpandSelection + ShrinkSelection.
        view.update_in(&mut window, |v, _win, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.clone();
            es.update(cx, |s, cx| s.set_selected_range(18..18, cx));
        });
        window.dispatch_action(ExpandSelection);
        let after_expand = view.read_with(&window, |v, cx| {
            v.active_tab()
                .unwrap()
                .buffer
                .editor_state
                .read(cx)
                .selected_range()
        });
        assert!(after_expand.end > after_expand.start);
        window.dispatch_action(ShrinkSelection);
        view.read_with(&window, |v, cx| {
            let es = v.active_tab().unwrap().buffer.editor_state.read(cx);
            assert_eq!(es.selected_range(), 18..18);
        });
    }
}
