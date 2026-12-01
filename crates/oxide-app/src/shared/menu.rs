//! Shared context-menu item builders with hover and active click feedback.

use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, ElementId, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, rems,
};

use crate::theme::OxideTheme;

/// Builds a [`PopupMenuItem`] with pointer cursor, hover highlight, and pressed
/// (`active`) visual feedback matching the rest of Oxide.
pub fn context_menu_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    reserve_icon_space: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> PopupMenuItem {
    let id = id.into();
    let label: SharedString = label.into();
    let a11y_label = label.clone();

    PopupMenuItem::element(move |_, cx| {
        let palette = OxideTheme::read(cx).palette;
        let radius = cx.theme().radius;
        let row_id = id.clone();
        let text = label.clone();
        let icon_opt = icon.clone();

        h_flex()
            .id(row_id)
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h(rems(1.625))
            .px(rems(0.5))
            .mx(rems(-0.5))
            .gap_x_1()
            .items_center()
            .rounded(radius)
            .cursor_pointer()
            .hover(move |s| s.bg(palette.element_hover).text_color(palette.text_bright))
            .active(move |s| s.bg(palette.element_active).text_color(palette.text_bright))
            .when_some(icon_opt, |row, icon_name| {
                row.child(Icon::new(icon_name).xsmall())
            })
            .when(icon.is_none() && reserve_icon_space, |row| {
                row.child(Icon::empty().xsmall())
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text),
            )
    })
    .accessibility_label(a11y_label)
    .on_click(on_click)
}
