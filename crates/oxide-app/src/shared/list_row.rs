//! The compact list row shared by the Issues and Pull requests lists (ADR-0030, rule 6): one
//! row per object with fixed columns, reached with Tab and opened with Enter or Space, in a
//! list whose scrollbar keeps a gutter of its own so it never covers a row.

use gpui_kit::component::{h_flex, scroll::Scrollbar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    KeyDownEvent, ListState, ParentElement as _, Pixels, Rems, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, actions, div, px, rems,
    transparent_black,
};

use gpui_kit::base::ObservedElement;

use crate::theme::OxidePalette;
use crate::theme::scale::{radius, space};

/// The key context of an issue or pull request opened from a list.
pub const DETAIL_CONTEXT: &str = "GithubDetail";

actions!(github_list, [BackToList]);

/// Binds Esc to go back from an issue or pull request to its list. A deeper context (a text
/// field, a menu, a popover) handles Esc first.
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", BackToList, Some(DETAIL_CONTEXT))]);
}

/// Width of a written status column, wide enough for its longest word ("Changes requested").
pub const STATUS_COLUMN_WIDTH: Rems = rems(7.5);

/// What a row is expected to measure before the list lays it out.
pub const ROW_HEIGHT_ESTIMATE: Pixels = px(48.0);

/// A list with its vertical scrollbar in a gutter beside the rows, named `id`; the gutter is
/// `{id}-scrollbar`.
pub fn list_with_scrollbar_gutter(
    id: &'static str,
    list_state: &ListState,
    list: impl IntoElement,
) -> AnyElement {
    h_flex()
        .id(id)
        .test_support()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_start()
        .child(div().flex_1().min_w_0().h_full().child(list))
        .child(
            div()
                .id(SharedString::from(format!("{id}-scrollbar")))
                .test_support()
                .relative()
                .h_full()
                .w(Scrollbar::width())
                .flex_shrink_0()
                .child(Scrollbar::vertical(list_state)),
        )
        .into_any_element()
}

/// The frame of one row: a Tab stop with a focus ring and a hover fill, laid out as columns.
pub fn list_row(
    id: SharedString,
    focus: &FocusHandle,
    palette: &OxidePalette,
) -> ObservedElement<Stateful<Div>> {
    let focus_ring = palette.border_focused;
    let hover = palette.elevated;
    let pressed = palette.element_active;
    h_flex()
        .id(id)
        .test_support()
        .track_focus(focus)
        .w_full()
        .px(space::SM)
        .py(space::XS)
        .gap(space::SM)
        .items_center()
        .rounded(radius::MD)
        .border_1()
        .border_color(transparent_black())
        .hover(move |el| el.bg(hover))
        .active(move |el| el.bg(pressed))
        .focus_visible(move |el| el.border_color(focus_ring))
}

/// Whether `event` opens the focused row: Enter or Space without modifiers.
pub fn opens_row(event: &KeyDownEvent) -> bool {
    let keystroke = &event.keystroke;
    matches!(keystroke.key.as_str(), "enter" | "space") && !keystroke.modifiers.modified()
}

/// Adds the shared list padding to the slot that holds a row.
pub fn row_slot(slot: Stateful<Div>, is_first: bool, is_last: bool) -> Stateful<Div> {
    slot.w_full()
        .px(space::SM)
        .when(is_first, |d| d.pt(space::SM))
        .when(is_last, |d| d.pb(space::SM))
}
