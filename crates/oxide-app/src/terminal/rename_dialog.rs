//! Modal dialog for renaming a Terminal in the sidebar.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, Styled as _, Subscription, TestSupportExt as _, Window, div,
};

type RenameCallback = Arc<dyn Fn(String, &mut Window, &mut App)>;

/// Modal dialog opened when renaming a Terminal (`Rename` context menu or double-click).
pub struct RenameTerminalDialog {
    input: Entity<InputState>,
    on_rename: RenameCallback,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _subscription: Subscription,
}

fn close_dialog_slot(slot: &Cell<Option<DialogId>>, window: &mut Window, cx: &mut App) {
    if let Some(id) = slot.get() {
        window.close_dialog_by_id(id, cx);
    } else {
        window.close_dialog(cx);
    }
}

impl RenameTerminalDialog {
    /// Creates a rename dialog pre-filled with `current_name` (selected for quick replacement).
    pub fn new(
        current_name: String,
        on_rename: RenameCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let len = current_name.len();
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Terminal name");
            s.set_value(current_name, window, cx);
            s.set_selected_range(0..len, cx);
            s
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                _ => {}
            },
        );
        Self {
            input,
            on_rename,
            dialog_id: Rc::new(Cell::new(None)),
            _subscription: subscription,
        }
    }

    /// Associates the opened `DialogId` so Enter, Escape, and action buttons close this dialog.
    pub fn set_dialog_id(&self, id: DialogId) {
        self.dialog_id.set(Some(id));
    }

    /// Focuses the name input inside the dialog.
    pub fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    fn trimmed_name(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.trimmed_name(cx);
        if next.is_empty() {
            return;
        }
        let on_rename = Arc::clone(&self.on_rename);
        close_dialog_slot(&self.dialog_id, window, cx);
        on_rename(next, window, cx);
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        close_dialog_slot(&self.dialog_id, window, cx);
    }
}

impl Render for RenameTerminalDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let can_submit = !self.trimmed_name(cx).is_empty();
        let hint = if can_submit {
            "Enter to rename · Esc to cancel"
        } else {
            "Enter a name for this terminal."
        };

        v_flex()
            .id("rename-terminal-dialog")
            .test_support()
            .w_full()
            .gap_3()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        this.cancel(window, cx);
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.submit(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child("Name"),
                    )
                    .child(Input::new(&self.input).id("rename-terminal-input"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("rename-terminal-cancel")
                            .ghost()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel(window, cx);
                            })),
                    )
                    .child(
                        Button::new("rename-terminal-submit")
                            .primary()
                            .small()
                            .label("Rename")
                            .disabled(!can_submit)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            )
    }
}
