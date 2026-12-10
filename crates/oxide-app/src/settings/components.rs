//! Presentational pieces of the Settings page: cards, rows, switches, buttons and status pills.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, TestSupportExt as _, Window, div, px, relative,
    rems,
};

use crate::theme::scale::{ButtonRole, radius, space, text};
use crate::theme::{OxidePalette, with_alpha};

pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A bordered, rounded card whose rows are separated by hairlines.
pub fn card(p: OxidePalette, rows: Vec<AnyElement>) -> AnyElement {
    v_flex()
        .w_full()
        .rounded(radius::LG)
        .border_1()
        .border_color(p.border)
        .bg(p.surface)
        .overflow_hidden()
        .children(rows.into_iter().enumerate().map(|(index, row)| {
            div()
                .w_full()
                .when(index > 0, |el| el.border_t_1().border_color(p.border))
                .child(row)
        }))
        .into_any_element()
}

/// One card row: label on the left, controls on the right.
pub fn row(label: impl IntoElement, controls: impl IntoElement) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_x(space::LG)
        .px(space::LG)
        .py_3()
        .child(label)
        .child(controls)
        .into_any_element()
}

/// A row without a controls column (stacked content, messages).
pub fn block(content: impl IntoElement) -> AnyElement {
    v_flex()
        .w_full()
        .gap(space::MD)
        .px(space::LG)
        .py_3()
        .child(content)
        .into_any_element()
}

/// The right-hand controls of a row.
pub fn controls() -> gpui_kit::Div {
    h_flex().flex_none().items_center().gap(space::SM)
}

/// Strong title with an optional muted note under it. `max_note` caps the note width (60ch for toggles).
pub fn label(
    p: OxidePalette,
    title: impl Into<SharedString>,
    note: Option<SharedString>,
    max_note: f32,
) -> gpui_kit::Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(space::XS)
        .child(
            div()
                .id("settings-row-label")
                .test_support()
                .text_size(text::SM)
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text)
                .child(title.into()),
        )
        .when_some(note, |col, note| col.child(note_text(p, note, max_note)))
}

/// A muted 12 px paragraph (the `.settings-note` class).
pub fn note_text(p: OxidePalette, text: impl Into<SharedString>, max_width: f32) -> gpui_kit::Div {
    div()
        .max_w(rems(max_width / 16.0))
        .text_size(text::XS)
        .line_height(relative(1.6))
        .text_color(p.text_muted)
        .child(text.into())
}

pub fn error_text(p: OxidePalette, text: impl Into<SharedString>) -> gpui_kit::Div {
    div()
        .text_size(text::XS)
        .line_height(relative(1.5))
        .text_color(p.error)
        .child(text.into())
}

/// A small heading above a card (Indentation, Display, CLI tools...).
pub fn group_title(p: OxidePalette, text: impl Into<SharedString>) -> AnyElement {
    div()
        .mt(space::MD)
        .mb(space::XXS)
        .text_size(text::XS)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text_muted)
        .child(text.into())
        .into_any_element()
}

/// The standard switch: reachable with Tab, toggled with Space or Enter.
pub fn switch(
    _p: OxidePalette,
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    on: bool,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    Switch::new(id)
        .accessibility_label(name)
        // Large is the size whose track is 24 px tall, the smallest pointer target.
        .large()
        .checked(on)
        .on_change(move |value, window, cx| on_toggle(*value, window, cx))
        .flex_none()
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Normal,
    Primary,
}

/// A standard command button of a Settings row: outlined, or filled for the row's commit.
pub fn button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    kind: ButtonKind,
    disabled: bool,
    on_click: ClickHandler,
) -> AnyElement {
    Button::new(id)
        .map(|button| match kind {
            ButtonKind::Primary => button.primary(),
            ButtonKind::Normal => button.outline(),
        })
        .with_size(ButtonRole::Command.size())
        .flex_none()
        .label(text)
        .disabled(disabled)
        .on_click(move |ev, window, cx| on_click(ev, window, cx))
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PillKind {
    Muted,
    Ok,
    Warn,
}

/// The `.github-status-pill`: 22 px tall capsule with optional leading icon.
pub fn pill(
    p: OxidePalette,
    kind: PillKind,
    text: impl Into<SharedString>,
    icon: Option<Icon>,
) -> AnyElement {
    let (fg, bg, border) = match kind {
        PillKind::Muted => (p.text_muted, p.elevated, p.border),
        PillKind::Ok => (
            p.green_on_tint(),
            with_alpha(p.success, 0.12),
            with_alpha(p.success, 0.35),
        ),
        PillKind::Warn => (
            p.warning,
            with_alpha(p.warning, 0.12),
            with_alpha(p.warning, 0.35),
        ),
    };
    Tag::custom(bg, fg, border)
        .rounded_full()
        .flex_none()
        .h(rems(1.375))
        .px(space::SM)
        .py_0()
        .gap_1()
        .text_size(text::XS)
        .font_weight(FontWeight::MEDIUM)
        .when_some(icon, |el, icon| {
            el.child(icon.size(px(13.0)).text_color(fg))
        })
        .child(text.into())
        .into_any_element()
}
