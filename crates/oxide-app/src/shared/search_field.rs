//! The search field at the top of the Issues and Pull Request lists.

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    input::{Input, InputState},
};
use gpui_kit::{
    App, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _,
};

use crate::theme::OxideTheme;

/// A quiet field that shows focus by lifting its border, without the accent ring.
pub fn render_search_field(
    input: &Entity<InputState>,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let palette = OxideTheme::read(cx).palette;
    let focused = input.read(cx).focus_handle(cx).is_focused(window);

    div()
        .flex()
        .items_center()
        .w_full()
        .h_8()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .bg(palette.background)
        .map(|field| {
            if focused {
                field.border_color(palette.text_disabled)
            } else {
                field
                    .border_color(palette.border)
                    .hover(|s| s.border_color(palette.element_border))
            }
        })
        .child(
            Input::new(input)
                .small()
                .h_full()
                .appearance(false)
                .cleanable(true)
                .prefix(
                    Icon::new(IconName::Search)
                        .small()
                        .text_color(palette.text_muted),
                ),
        )
}
