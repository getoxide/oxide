//! Keys typed into the Terminal: the command line, its history and completion, or the PTY.

use std::rc::Rc;

use gpui_kit::component::input::{Position, TextareaState};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, KeyDownEvent, ScrollHandle, Window,
};

use super::TerminalSessionView;
use super::clipboard::TerminalOs;
use crate::completion_menu::CompletionMenu;
use crate::history_modal::TerminalHistoryModal;
use crate::model::{KITTY_DISAMBIGUATE, translate_pty_key};
use oxide_ui::bridge::run_core;
use oxide_ui::shortcuts::{ParsedShortcut, ShortcutActionId, ShortcutsGlobal};

/// Returns whether `keystroke` should copy the active terminal selection on `os`.
///
/// On macOS, `Cmd+C` and `Ctrl+Shift+C` copy; bare `Ctrl+C` always sends `0x03`.
/// On Windows and Linux, bare `Ctrl+C` also copies when a selection is active (otherwise `on_key_down`
/// falls through and sends `0x03`).
pub(super) fn should_copy_on_keystroke(os: TerminalOs, keystroke: &gpui_kit::Keystroke) -> bool {
    let m = &keystroke.modifiers;
    if m.alt || !keystroke.key.eq_ignore_ascii_case("c") {
        return false;
    }
    if m.platform || (m.control && m.shift) {
        return true;
    }
    !matches!(os, TerminalOs::MacOs) && m.control && !m.platform && !m.shift
}

/// Puts `value` in the command line with the caret after it, where typing goes on (`set_value`
/// alone leaves a multi-line editor's caret at the start).
pub(super) fn set_command_line(
    input: &mut TextareaState,
    value: impl Into<String>,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let value = value.into();
    // Columns count characters; one past the end is clamped to it.
    let line = u32::try_from(value.matches('\n').count()).unwrap_or(u32::MAX);
    let col = u32::try_from(
        value
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count(),
    )
    .unwrap_or(u32::MAX);
    input.set_value(value, window, cx);
    input.set_cursor_position(Position::new(line, col), window, cx);
}

impl TerminalSessionView {
    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.history_modal.is_some() {
            return;
        }
        let m = &event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if key == "escape"
            && !m.control
            && !m.alt
            && !m.platform
            && !m.shift
            && self.link_hint.take().is_some()
        {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let parser_active = self.model.fullscreen_parser_active();

        if should_copy_on_keystroke(TerminalOs::current(), &event.keystroke)
            && self.copy_selection(cx)
        {
            if m.control && !m.shift && !m.platform && !m.alt {
                self.clear_terminal_selection(cx);
            }
            cx.stop_propagation();
            return;
        }

        if self.handle_paste_keystroke_for_os(
            TerminalOs::current(),
            &event.keystroke,
            self.model.running || parser_active,
            window,
            cx,
        ) {
            cx.stop_propagation();
            return;
        }

        if m.shift
            && !m.control
            && !m.alt
            && !m.platform
            && matches!(key, "pageup" | "pagedown" | "home" | "end")
        {
            let fullscreen = self.model.is_fullscreen_viewport();
            if !fullscreen || !self.model.fullscreen_parser.screen().alternate_screen() {
                self.handle_scroll_jump_key(key, fullscreen, window, cx);
                cx.stop_propagation();
                return;
            }
        }

        // Terminal priority: Ctrl+C sends 0x03 to the PTY so programs (like Antigravity) can
        // handle single/double Ctrl+C themselves; the Interrupt button force-stops if needed.
        if m.control
            && !m.platform
            && !m.alt
            && !m.shift
            && key.eq_ignore_ascii_case("c")
            && (self.model.running || parser_active)
        {
            self.cancel_scroll_animations();
            self.snap_fullscreen_to_bottom(cx);
            self.model.mark_ssh_user_interacted();
            let bytes = if (self.model.active_kitty_keyboard_flags() & KITTY_DISAMBIGUATE) != 0 {
                b"\x1b[99;5u".to_vec()
            } else {
                vec![0x03]
            };
            self.write_bytes(bytes, cx);
            cx.stop_propagation();
            return;
        }

        if m.control
            && !m.platform
            && !m.alt
            && !m.shift
            && key.eq_ignore_ascii_case("l")
            && !self.model.running
            && !parser_active
        {
            self.model.clear_blocks();
            cx.notify();
            cx.stop_propagation();
            return;
        }

        let history_shortcut = if cfg!(target_os = "macos") {
            m.platform && !m.control && !m.alt && !m.shift
        } else {
            m.control && !m.platform && !m.alt && !m.shift
        };
        if history_shortcut
            && key.eq_ignore_ascii_case("r")
            && !self.model.running
            && !parser_active
        {
            self.open_history_modal(window, cx);
            cx.stop_propagation();
            return;
        }

        // Let active Global/Terminal shortcuts (e.g. F6, Mod+Shift+..., Terminal zoom, New
        // Terminal) reach GPUI's keybinding dispatcher instead of `translate_pty_key`.
        if let Some(shortcuts) = cx.try_global::<ShortcutsGlobal>() {
            let is_mac = cfg!(target_os = "macos");
            let matches_shortcut = oxide_ui::shortcuts::SHORTCUT_SPECS
                .iter()
                .filter(|spec| spec.scope != oxide_ui::shortcuts::ShortcutScope::Code)
                .any(|spec| {
                    ParsedShortcut::parse(shortcuts.binding(spec.id)).is_some_and(|mut parsed| {
                        let allowed_in_terminal = !parsed.is_terminal_conflict(is_mac)
                            || shortcuts.is_explicit_override(spec.id)
                            || spec.id == ShortcutActionId::NewTerminalPicker
                            || spec.id == ShortcutActionId::NewRemoteTerminalPicker;
                        if !allowed_in_terminal {
                            return false;
                        }
                        if parsed.matches_keystroke(&event.keystroke, is_mac) {
                            return true;
                        }
                        if spec.id == ShortcutActionId::TerminalZoomIn
                            && parsed.key == "+"
                            && !parsed.shift
                        {
                            for (alt_key, alt_shift) in [("=", false), ("=", true), ("+", true)] {
                                parsed.key = alt_key.to_string();
                                parsed.shift = alt_shift;
                                if parsed.matches_keystroke(&event.keystroke, is_mac) {
                                    return true;
                                }
                            }
                        }
                        false
                    })
                });
            if matches_shortcut {
                return;
            }
        }

        if (self.model.running || parser_active)
            && let Some(bytes) = translate_pty_key(
                event,
                self.model.active_application_cursor(),
                window.capslock().on,
                self.model.active_kitty_keyboard_flags(),
            )
        {
            self.cancel_scroll_animations();
            self.snap_fullscreen_to_bottom(cx);
            self.model.mark_ssh_user_interacted();
            self.write_bytes(bytes, cx);
            self.follow_output = true;
            self.scroll_handle.scroll_to_bottom();
            cx.stop_propagation();
            return;
        }

        if !key.is_empty() {
            self.cancel_scroll_animations();
        }

        if key == "right"
            && !m.control
            && !m.platform
            && !m.alt
            && let Some(suggestion) = self.inline_suggestion(cx)
        {
            self.composer.update(cx, |input, cx| {
                set_command_line(input, suggestion, window, cx);
            });
            cx.stop_propagation();
            return;
        }

        if (key == "up" || key == "down")
            && !m.control
            && !m.platform
            && !m.alt
            && let Some(menu) = self.completion.as_mut()
        {
            menu.step(key == "up");
            self.show_completion(window, cx);
            cx.stop_propagation();
            return;
        }

        if key == "up" && !m.control && !m.platform && !m.alt && !self.model.history.is_empty() {
            self.step_history_up(window, cx);
            cx.stop_propagation();
            return;
        }

        if key == "down"
            && !m.control
            && !m.platform
            && !m.alt
            && self.model.is_navigating_history()
        {
            self.step_history_down(window, cx);
            cx.stop_propagation();
        }
    }

    /// Tab completes the command line, or goes to the running program; Shift+Tab goes to the
    /// program only. Neither moves focus out of the Terminal.
    pub(super) fn on_tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.running || self.model.fullscreen_parser_active() {
            self.cancel_scroll_animations();
            self.snap_fullscreen_to_bottom(cx);
            let bytes = if back {
                if (self.model.active_kitty_keyboard_flags() & KITTY_DISAMBIGUATE) != 0 {
                    b"\x1b[9;2u".to_vec()
                } else {
                    b"\x1b[Z".to_vec()
                }
            } else {
                b"\t".to_vec()
            };
            self.write_bytes(bytes, cx);
            self.follow_output = true;
            self.scroll_handle.scroll_to_bottom();
        } else if let Some(menu) = self.completion.as_mut() {
            menu.step(back);
            self.show_completion(window, cx);
        } else if !back {
            // Tab completes the word being typed, or lists what can come next when there is
            // none yet; the suggested command shown after the cursor is the Right arrow's.
            self.request_tab_completion(window, cx);
        }
    }

    pub(super) fn request_tab_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_completion(window.window_handle(), cx);
    }

    pub(super) fn request_completion(
        &mut self,
        window_handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.model.shell_id else {
            return;
        };
        let line = self.composer.read(cx).value().to_string();
        let cursor = line.encode_utf16().count();
        let sent = line.clone();
        run_core(
            cx,
            move |core| core.complete_terminal(id, &line, cursor),
            move |this, result, cx| {
                let Ok(completion) = result else {
                    return;
                };
                // The line changed while the shell was asked: this answer is for another line.
                if this.composer.read(cx).value() != sent.as_str() {
                    return;
                }
                let items = completion.matches.into_iter().map(|m| m.text).collect();
                let Some(mut menu) = CompletionMenu::new(
                    &sent,
                    completion.replacement_index,
                    completion.replacement_length,
                    items,
                ) else {
                    return;
                };
                if menu.word_is_complete() {
                    let next = menu.next_word_line();
                    let _updated = window_handle.update(cx, |_, window, cx| {
                        this.composer.update(cx, |input, cx| {
                            set_command_line(input, next, window, cx);
                        });
                    });
                    this.request_completion(window_handle, cx);
                    return;
                }
                if menu.is_single() {
                    menu.select(0);
                }
                let next = menu.line();
                this.completion = (!menu.is_single()).then_some(menu);
                this.completion_scroll = ScrollHandle::new();
                let _updated = window_handle.update(cx, |_, window, cx| {
                    this.composer.update(cx, |input, cx| {
                        set_command_line(input, next, window, cx);
                    });
                });
                cx.notify();
            },
        )
        .detach();
    }

    /// Puts the menu's current choice in the command line.
    pub(super) fn show_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.completion.as_ref().and_then(|menu| menu.selected) {
            self.completion_scroll.scroll_to_item(ix);
        }
        if let Some(line) = self.completion.as_ref().map(CompletionMenu::line) {
            self.composer.update(cx, |input, cx| {
                set_command_line(input, line, window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn inline_suggestion(&self, cx: &App) -> Option<String> {
        self.model.suggestion(&self.composer.read(cx).value())
    }

    pub(super) fn set_composer_from_history(
        &mut self,
        cmd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigating_history = true;
        self.composer.update(cx, |input, cx| {
            set_command_line(input, cmd, window, cx);
        });
        self.navigating_history = false;
    }

    pub(super) fn step_history_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.composer.read(cx).value();
        if let Some(command) = self.model.history_up(&line) {
            self.set_composer_from_history(command, window, cx);
            cx.notify();
        }
    }

    pub(super) fn step_history_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = self.model.history_down() {
            self.set_composer_from_history(command, window, cx);
            cx.notify();
        }
    }

    pub(super) fn close_history_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_modal.take().is_some() {
            self.focus_for_input(window, cx);
            cx.notify();
        }
    }

    pub(super) fn open_history_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_modal.is_some() {
            return;
        }
        self.completion = None;
        let view_pick = cx.entity();
        let view_dismiss = cx.entity();
        let history = self.model.shared_history();
        let tab_id = self.model.tab_id;
        let modal = cx.new(|cx| {
            TerminalHistoryModal::new(
                tab_id,
                &history,
                Rc::new(move |cmd, run_immediately, window, cx| {
                    view_pick.update(cx, |this, cx| {
                        this.history_modal = None;
                        this.model.leave_history();
                        if run_immediately {
                            this.submit_command(&cmd, window, cx);
                        } else {
                            this.composer.update(cx, |input, cx| {
                                set_command_line(input, cmd, window, cx);
                            });
                            this.focus_composer(window, cx);
                        }
                        cx.notify();
                    });
                }),
                Rc::new(move |window, cx| {
                    view_dismiss.update(cx, |this, cx| {
                        this.close_history_modal(window, cx);
                    });
                }),
                window,
                cx,
            )
        });
        self.history_modal = Some(modal);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Keystroke;

    #[test]
    fn copy_shortcut_matches_os_conventions() {
        let ctrl_c = Keystroke::parse("ctrl-c").expect("parse ctrl-c");
        let ctrl_shift_c = Keystroke::parse("ctrl-shift-c").expect("parse ctrl-shift-c");
        let cmd_c = Keystroke::parse("cmd-c").expect("parse cmd-c");
        let alt_ctrl_c = Keystroke::parse("ctrl-alt-c").expect("parse ctrl-alt-c");

        assert!(should_copy_on_keystroke(TerminalOs::Windows, &ctrl_c));
        assert!(should_copy_on_keystroke(TerminalOs::Linux, &ctrl_c));
        assert!(!should_copy_on_keystroke(TerminalOs::MacOs, &ctrl_c));

        for os in [TerminalOs::MacOs, TerminalOs::Linux, TerminalOs::Windows] {
            assert!(should_copy_on_keystroke(os, &ctrl_shift_c));
            assert!(should_copy_on_keystroke(os, &cmd_c));
            assert!(!should_copy_on_keystroke(os, &alt_ctrl_c));
        }
    }
}
