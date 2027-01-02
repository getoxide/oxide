//! The view's root element: key and action handlers, and what is drawn where.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Copy as InputCopy, Enter as InputEnter, Escape as InputEscape, IndentInline, MoveDown,
    MoveRight, MoveUp, OutdentInline, Paste as InputPaste, SelectToEndOfLine, SelectToStartOfLine,
};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Context, ExternalPaths, Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement as _, Render, Styled as _, TestSupportExt as _,
    Window, div, prelude::FluentBuilder as _, px,
};

use super::TerminalSessionView;
use super::branch::BRANCH_FILTER_FROM;
use super::clipboard::{TerminalOs, clipboard_has_uploadable_media, drop_target_style};
use super::input::{set_command_line, should_copy_on_keystroke};
use oxide_ui::assets::LucideIcon;
use oxide_ui::drag::DraggedFilePath;
use oxide_ui::drag::DraggedGithubLink;
use oxide_ui::shortcuts::{SwitchTerminalBranch, TERMINAL_CONTEXT, TerminalTab, TerminalTabPrev};
use oxide_ui::theme::OxideTheme;

impl Render for TerminalSessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fullscreen = self.model.is_fullscreen_viewport();
        let palette = OxideTheme::read(cx).palette;
        let terminal_bg = palette.terminal_bg;
        let suggestion = self.inline_suggestion(cx);
        let mono_font = cx.theme().mono_font_family.clone();
        let term_font_size = f32::from(
            OxideTheme::read(cx)
                .appearance
                .font_style(oxide_ui::theme::FontRole::Terminal)
                .size,
        );
        let view_focus_click = cx.entity();
        if std::mem::take(&mut self.refocus_composer)
            && !fullscreen
            && self.focus_handle.is_focused(window)
        {
            self.focus_composer(window, cx);
        }
        if self.restore_focus_on_branch_close && !self.branch_popover_open {
            self.restore_focus_on_branch_close = false;
            self.focus_for_input(window, cx);
        }
        if self.branch_focus_filter_on_load
            && self.branch_popover_open
            && !self.model.branch_loading
        {
            self.branch_focus_filter_on_load = false;
            if self.model.branch_choices.len() > BRANCH_FILTER_FROM {
                self.branch_filter
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
            }
        }
        let composer_focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let show_composer = !self.model.closed && !fullscreen && !self.model.show_running;
        if !show_composer {
            self.command_cursor.reset();
        }

        v_flex()
            .id(("terminal-session", self.model.tab_id))
            .test_support()
            .key_context(TERMINAL_CONTEXT)
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.note_user_input(cx);
                let m = &event.keystroke.modifiers;
                let key = event.keystroke.key.as_str();
                if this.branch_popover_open || this.history_modal.is_some() {
                    return;
                }
                let ctrl_only = m.control && !m.platform && !m.alt && !m.shift;
                if this.has_input_focus(window, cx)
                    && m.shift
                    && !m.control
                    && !m.alt
                    && !m.platform
                    && matches!(key, "pageup" | "pagedown" | "home" | "end")
                {
                    let fullscreen = this.model.is_fullscreen_viewport();
                    if !fullscreen || !this.model.is_alternate_screen() {
                        this.handle_scroll_jump_key(key, fullscreen, window, cx);
                        cx.stop_propagation();
                    }
                } else if ctrl_only
                    && this.has_input_focus(window, cx)
                    && key.eq_ignore_ascii_case("d")
                    && this.model.ssh.is_some()
                    && !this.model.running
                    && !this.model.fullscreen_parser_active()
                    && this.composer.read(cx).value().is_empty()
                {
                    // Send EOF to the remote shell so Ctrl-D disconnects like plain `ssh` / tmux.
                    this.write_bytes(vec![0x04], cx);
                    cx.stop_propagation();
                } else if should_copy_on_keystroke(TerminalOs::current(), &event.keystroke) {
                    let composer_has_selection =
                        this.composer.read(cx).focus_handle(cx).is_focused(window)
                            && !this.composer.read(cx).selected_range().is_empty();
                    if composer_has_selection {
                        return;
                    }
                    if this.copy_selection(cx) {
                        if ctrl_only {
                            this.clear_terminal_selection(cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                }

                // Cancel an idle draft only after giving selection copy priority.
                if ctrl_only
                    && key.eq_ignore_ascii_case("c")
                    && this.has_input_focus(window, cx)
                    && !this.model.running
                    && !this.model.fullscreen_parser_active()
                {
                    this.model.leave_history();
                    this.completion = None;
                    this.composer.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            // The command line's own Tab binding (indent) and the window's (focus traversal)
            // would take Tab before the Terminal sees it.
            // A capture listener does not stop the action by itself: without stop_propagation the
            // Terminal's own Tab binding would run as well, and complete the line twice.
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                this.on_tab(false, window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                this.on_tab(true, window, cx);
                cx.stop_propagation();
            }))
            // With the menu open, Enter keeps the chosen candidate and Escape goes back to the
            // word as typed; neither runs the command.
            // The editor moves its caret with the arrows before the Terminal sees them; with the
            // menu open they move through the candidates instead.
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if let Some(menu) = this.completion.as_mut() {
                    menu.step(true);
                    this.show_completion(window, cx);
                    cx.stop_propagation();
                } else if !this.model.running
                    && !this.model.is_alternate_screen()
                    && !this.model.history.is_empty()
                    && (this.model.is_navigating_history()
                        || this.composer.read(cx).cursor_position().line == 0)
                {
                    this.step_history_up(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if let Some(menu) = this.completion.as_mut() {
                    menu.step(false);
                    this.show_completion(window, cx);
                    cx.stop_propagation();
                } else if !this.model.running
                    && !this.model.is_alternate_screen()
                    && this.model.is_navigating_history()
                {
                    this.step_history_down(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveRight, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if !this.model.running
                    && !this.model.is_alternate_screen()
                    && this.completion.is_none()
                {
                    let (value, pos) = {
                        let input = this.composer.read(cx);
                        (input.value().to_string(), input.cursor_position())
                    };
                    if !value.is_empty()
                        && !value.contains('\n')
                        && pos.line == 0
                        && pos.character as usize >= value.chars().count()
                        && let Some(suggestion) = this.inline_suggestion(cx)
                    {
                        this.composer.update(cx, |input, cx| {
                            set_command_line(input, suggestion, window, cx);
                        });
                        cx.stop_propagation();
                    }
                }
            }))
            .capture_action(cx.listener(|this, _: &InputEnter, _, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if this.completion.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if this.link_hint.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if let Some(menu) = this.completion.as_mut() {
                    menu.unselect();
                    this.show_completion(window, cx);
                    this.completion = None;
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &SelectToStartOfLine, window, cx| {
                if !this.branch_popover_open
                    && this.history_modal.is_none()
                    && this.has_input_focus(window, cx)
                {
                    let fullscreen = this.model.is_fullscreen_viewport();
                    if !fullscreen || !this.model.is_alternate_screen() {
                        this.handle_scroll_jump_key("home", fullscreen, window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .capture_action(cx.listener(|this, _: &SelectToEndOfLine, window, cx| {
                if !this.branch_popover_open
                    && this.history_modal.is_none()
                    && this.has_input_focus(window, cx)
                {
                    let fullscreen = this.model.is_fullscreen_viewport();
                    if !fullscreen || !this.model.is_alternate_screen() {
                        this.handle_scroll_jump_key("end", fullscreen, window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &TerminalTab, window, cx| {
                this.on_tab(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TerminalTabPrev, window, cx| {
                this.on_tab(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchTerminalBranch, window, cx| {
                this.open_branch_popover(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &InputCopy, window, cx| {
                let composer_has_selection =
                    this.composer.read(cx).focus_handle(cx).is_focused(window)
                        && !this.composer.read(cx).selected_range().is_empty();
                if !composer_has_selection && this.copy_selection(cx) {
                    if !matches!(TerminalOs::current(), TerminalOs::MacOs) {
                        this.clear_terminal_selection(cx);
                    }
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .capture_action(cx.listener(|this, _: &InputPaste, window, cx| {
                if cx
                    .read_from_clipboard()
                    .is_some_and(|item| clipboard_has_uploadable_media(&item))
                    && this.paste_from_clipboard(window, cx, true)
                {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &InputPaste, window, cx| {
                if this.paste_from_clipboard(window, cx, true) {
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|_, action: &InputEnter, _, cx| {
                if !action.shift {
                    cx.stop_propagation();
                }
            }))
            // Every button: the program may take the click to move its cursor.
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.note_user_input(cx)))
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                // Prevent `track_focus` on this container from re-focusing `self.focus_handle`
                // after `focus_composer` transfers focus to the command line.
                window.prevent_default();
                view_focus_click.update(cx, |this, cx| {
                    this.focus_for_input(window, cx);
                    cx.notify();
                });
            })
            .drag_over::<DraggedFilePath>(|style, _, _, cx| drop_target_style(style, cx))
            .drag_over::<ExternalPaths>(|style, _, _, cx| drop_target_style(style, cx))
            .drag_over::<DraggedGithubLink>(|style, _, _, cx| drop_target_style(style, cx))
            .on_drop(cx.listener(Self::on_drop_paths))
            .on_drop(cx.listener(Self::on_drop_sidebar_file))
            .on_drop(cx.listener(Self::on_drop_github_link))
            .size_full()
            .bg(terminal_bg)
            .when_some(self.model.error.as_ref(), |col, err| {
                col.child(
                    div()
                        .px_4()
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(err.clone()),
                )
            })
            .when_some(self.model.ssh_upload_error.as_ref(), |col, err| {
                col.child(
                    h_flex()
                        .id(("ssh-upload-error", self.model.tab_id))
                        .flex_none()
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .gap(px(8.))
                        .items_center()
                        .border_b_1()
                        .border_color(cx.theme().danger)
                        .bg(palette.surface)
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(13.))
                                .text_color(cx.theme().danger),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(err.clone()),
                        )
                        .child(
                            Button::new(("ssh-upload-error-dismiss", self.model.tab_id))
                                .outline()
                                .xsmall()
                                .h(px(20.))
                                .px(px(7.))
                                .label("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_ssh_upload_error(cx);
                                })),
                        ),
                )
            })
            .child(if fullscreen {
                self.render_fullscreen(cx)
            } else {
                let suggesting = suggestion.is_some() && !self.model.show_running;
                self.render_blocks(term_font_size, &mono_font, suggesting, cx)
            })
            .when(self.model.closed, |col| {
                col.child(
                    h_flex()
                        .flex_none()
                        .min_h(px(oxide_ui::theme::BOTTOM_BAR_HEIGHT))
                        .px(px(20.))
                        .py(px(10.))
                        .gap(px(12.))
                        .items_center()
                        .border_t_1()
                        .border_color(palette.border)
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child("Shell exited.")
                        .child(
                            Button::new(("restart-shell", self.model.tab_id))
                                .small()
                                .outline()
                                .label("Start a new shell")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(ssh) = this.model.ssh.clone()
                                        && let Some(cb) = this.on_restart_ssh_shell.clone()
                                    {
                                        cb(ssh.connection_key, window, cx);
                                    } else {
                                        this.start_shell(cx);
                                    }
                                })),
                        ),
                )
            })
            // The command line is the next prompt of the Terminal itself: no card or fill, and its $
            // lines up with the $ of the Command blocks above.
            .when(show_composer, |col| {
                col.child(self.render_composer(
                    suggestion.as_deref(),
                    composer_focused,
                    term_font_size,
                    &mono_font,
                    cx,
                ))
            })
            .when_some(self.link_hint.clone(), |col, hint| {
                col.child(self.render_link_hint_popover(hint, window, cx))
            })
    }
}
