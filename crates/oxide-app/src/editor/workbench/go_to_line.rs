//! Go to line: the modal and the action that opens it.

use super::*;

struct GoToLineModal {
    input: Entity<InputState>,
    current_line: u32,
    total_lines: u32,
    on_submit: GoToLineCallback,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _sub: Subscription,
}

impl GoToLineModal {
    fn new(
        current_line: u32,
        total_lines: u32,
        on_submit: GoToLineCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Line or line:col (1-based), e.g. 42 or 42:10")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => {
                    let raw = state.read(cx).value().to_string();
                    if let Some((line, col)) = parse_line_col_input(&raw) {
                        let on_submit = Rc::clone(&this.on_submit);
                        close_dialog_slot(&this.dialog_id, window, cx);
                        on_submit(line, col, window, cx);
                    }
                }
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        Self {
            input,
            current_line,
            total_lines,
            on_submit,
            dialog_id: Rc::new(Cell::new(None)),
            _sub: sub,
        }
    }
}

impl Render for GoToLineModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let value = self.input.read(cx).value().to_string();
        let hint = match parse_line_col_input(&value) {
            Some((line, Some(col))) => format!("Jump to line {line}, column {col}"),
            Some((line, None)) => format!("Jump to line {line}"),
            None if value.trim().is_empty() => {
                format!(
                    "Current line {} of {} (enter line or line:col)",
                    self.current_line, self.total_lines
                )
            }
            None => "Enter a valid 1-based line number (e.g. 15 or 15:4)".to_string(),
        };

        v_flex()
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key.as_str() == "enter" {
                    let raw = this.input.read(cx).value().to_string();
                    if let Some((line, col)) = parse_line_col_input(&raw) {
                        let on_submit = Rc::clone(&this.on_submit);
                        close_dialog_slot(&this.dialog_id, window, cx);
                        on_submit(line, col, window, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .child(Input::new(&self.input).small())
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
    }
}

impl CodeWorkbenchView {
    pub fn go_to_line_1based(
        &mut self,
        line_1based: u32,
        col_1based: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary {
            return;
        }
        let path = tab.path.clone();
        let text = tab.editor_text(cx);
        let (line, col) = clamp_line_col(&text, line_1based, col_1based);
        self.jump_to(&path, line, col, window, cx);
    }

    pub fn toggle_go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_or_toggle_modal(EditorModalKind::GoToLine, window, cx) {
            return;
        }
        if !self.reveal_active_editor(window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary {
            return;
        }
        let (current_line, total_lines) = {
            let s = tab.buffer.editor_state.read(cx);
            let pos = s.cursor_position();
            let text = s.value();
            let lines = text.split('\n').count().max(1) as u32;
            (pos.line + 1, lines)
        };
        let weak = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let modal = cx.new(|cx| {
            GoToLineModal::new(
                current_line,
                total_lines,
                Rc::new(move |line, col, window, cx| {
                    let _updated = weak.update(cx, |this, cx| {
                        this.go_to_line_1based(line, col, window, cx);
                    });
                }),
                window,
                cx,
            )
        });
        let modal_for_dialog = modal.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let weak_close = weak_close.clone();
            dialog
                .title("Go to Line")
                .w(px(460.))
                .on_close(move |_, _, cx| {
                    let _updated = weak_close.update(cx, |this, _| {
                        if this
                            .active_modal_dialog
                            .is_some_and(|(k, _)| k == EditorModalKind::GoToLine)
                        {
                            this.active_modal_dialog = None;
                        }
                    });
                })
                .child(modal_for_dialog.clone())
        });
        modal.read(cx).dialog_id.set(Some(dialog_id));
        self.active_modal_dialog = Some((EditorModalKind::GoToLine, dialog_id));
    }

    pub(super) fn on_go_to_line_action(
        &mut self,
        _: &GoToLine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        self.toggle_go_to_line(window, cx);
    }
}
