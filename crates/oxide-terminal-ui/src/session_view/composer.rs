//! The command line: the next prompt of the Terminal, with its ghost suggestion, completion
//! menu and history search.

use gpui_kit::component::input::Textarea;
use gpui_kit::component::{
    ActiveTheme as _, InteractiveElementExt as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Stateful, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, div, prelude::FluentBuilder as _, px,
};

use super::TerminalSessionView;
use gpui_kit::SharedString;
use oxide_ui::theme::{OxidePalette, OxideTheme};

/// One row of the command line's history or completion menu.
fn menu_option(id: (&'static str, usize), selected: bool, palette: &OxidePalette) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
        .w_full()
        .h(px(24.))
        .px(px(6.))
        .gap(px(12.))
        .items_center()
        .rounded(px(3.))
        .cursor_pointer()
        .text_color(if selected {
            palette.text_bright
        } else {
            palette.text
        })
        .active(|s| s.bg(palette.element_active))
        .when(selected, |el| el.bg(palette.text_bright.opacity(0.10)))
        .when(!selected, |el| {
            el.hover(|s| s.bg(palette.text_bright.opacity(0.05)))
        })
}

pub(super) fn history_popup_layout(
    pane_width: f32,
    cursor_col: u32,
    char_width: f32,
) -> (f32, f32) {
    const TEXT_ORIGIN_X: f32 = 34.0;
    const EDGE_MARGIN: f32 = 14.0;
    const PREFERRED_WIDTH: f32 = 520.0;
    const MIN_WIDTH: f32 = 260.0;

    let max_available = (pane_width - EDGE_MARGIN * 2.0).max(MIN_WIDTH);
    let width = PREFERRED_WIDTH.min(max_available);
    let cursor_x = TEXT_ORIGIN_X + (cursor_col as f32) * char_width;
    let max_left = (pane_width - width - EDGE_MARGIN).max(EDGE_MARGIN);
    let left = cursor_x.clamp(EDGE_MARGIN, max_left);
    (left, width)
}

impl TerminalSessionView {
    pub(super) fn render_composer(
        &self,
        suggestion: Option<&str>,
        composer_focused: bool,
        term_font_size: f32,
        mono_font: &SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = OxideTheme::read(cx).palette;
        let term_line_height = (term_font_size * (20.0 / 13.0)).round();
        let current = self.composer.read(cx).value().to_string();
        let ghost = suggestion
            .and_then(|s| {
                s.strip_prefix(current.as_str())
                    .or_else(|| s.get(current.len()..))
            })
            .filter(|rest| !rest.is_empty())
            .map(str::to_string);
        let menu_rows: Vec<AnyElement> = if let Some(menu) = &self.completion {
            menu.items
                .iter()
                .enumerate()
                .map(|(ix, item)| {
                    menu_option(("completion-item", ix), menu.selected == Some(ix), &palette)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(menu) = this.completion.as_mut() {
                                menu.select(ix);
                            }
                            this.show_completion(window, cx);
                            this.completion = None;
                            this.focus_composer(window, cx);
                        }))
                        .when(menu.selected == Some(ix), |row| {
                            row.debug_selector(|| "completion-selected".into())
                        })
                        .child(div().flex_1().min_w_0().truncate().child(item.clone()))
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };
        let cursor_col = self.composer.read(cx).cursor_position().character;
        let pane_width = 54.0 + f32::from(self.model.pty_cols) * (term_font_size * 0.6);
        let (history_left, history_width) =
            history_popup_layout(pane_width, cursor_col, term_font_size * 0.6);
        v_flex()
            .relative()
            .w_full()
            .min_h(px(oxide_ui::theme::BOTTOM_BAR_HEIGHT))
            .flex_none()
            .pl(px(14.))
            .pr(px(20.))
            .py(px(6.))
            .gap(px(6.))
            .border_t_1()
            .border_color(palette.border)
            .child(self.render_prompt_context(cx))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_start()
                    .font_family(mono_font.clone())
                    .text_size(px(term_font_size))
                    .line_height(px(term_line_height))
                    .child(
                        div()
                            .flex_none()
                            .w(px(8.))
                            .mr(px(4.))
                            .py(px(4.))
                            .text_color(if composer_focused {
                                palette.text_accent
                            } else {
                                palette.text_disabled
                            })
                            .child("$"),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .py(px(2.))
                            // The rest of the suggested command, after what is typed.
                            .when_some(ghost, |editor, rest| {
                                editor.child(
                                    h_flex()
                                        .absolute()
                                        .top(px(4.))
                                        .left_0()
                                        .right_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(cx.theme().transparent)
                                                .child(current.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(palette.text_disabled)
                                                .child(rest),
                                        ),
                                )
                            })
                            .child(
                                // The editor's own padding moves into the gutter, so its
                                // text starts on the output's text edge.
                                div().ml(px(-8.)).child(
                                    Textarea::new(&self.composer)
                                        .appearance(false)
                                        .bordered(false)
                                        .small()
                                        .font_family(mono_font.clone())
                                        .text_size(px(term_font_size))
                                        .line_height(px(term_line_height)),
                                ),
                            ),
                    ),
            )
            .when(!menu_rows.is_empty(), |composer| {
                composer.child(
                    v_flex()
                        .id(("terminal-completion-popover", self.model.tab_id))
                        .debug_selector(|| "completion-menu".into())
                        .absolute()
                        .bottom_full()
                        .left(px(24.))
                        .min_w(px(220.))
                        .max_w(px(360.))
                        .p(px(3.))
                        .bg(palette.surface)
                        .border_1()
                        .border_color(palette.border)
                        .rounded(px(6.))
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if this.completion.take().is_some() {
                                cx.notify();
                            }
                        }))
                        .font_family(mono_font.clone())
                        .text_size(px(term_font_size))
                        .child(
                            // Scrolls by wheel and follows Tab and the arrows,
                            // without a scrollbar.
                            v_flex()
                                .id(("terminal-completion-list", self.model.tab_id))
                                .max_h(px(264.))
                                .overflow_y_scroll()
                                .lock_scroll_axis()
                                .track_scroll(&self.completion_scroll)
                                // The wheel scrolls the menu, not the output behind it.
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .children(menu_rows),
                        ),
                )
            })
            .when_some(self.history_modal.clone(), |composer, modal| {
                composer.child(
                    div()
                        .id(("terminal-history-popover", self.model.tab_id))
                        .test_support()
                        .absolute()
                        .bottom_full()
                        .mb(px(6.))
                        .left(px(history_left))
                        .w(px(history_width))
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(palette.border)
                        .rounded(cx.theme().radius_lg)
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                            this.close_history_modal(window, cx);
                        }))
                        .child(modal),
                )
            })
    }
}
