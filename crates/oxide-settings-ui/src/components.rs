//! Presentational pieces of the Settings page: cards, rows, switches, buttons and status pills.

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, FontWeight, IntoElement,
    ParentElement as _, SharedString, Styled as _, Window, div, px, relative,
};

use oxide_ui::theme::{OxidePalette, with_alpha};

/// Returns a stable tab-stop `FocusHandle` keyed in `window` state.
pub fn keyed_focus_handle(
    key: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    window
        .use_keyed_state(key.into(), cx, |_, cx| cx.focus_handle().tab_stop(true))
        .read(cx)
        .clone()
}

pub fn button_focus_handle(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    let id = id.into();
    keyed_focus_handle(
        SharedString::from(format!("settings-btn-focus-{id:?}")),
        window,
        cx,
    )
}

pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A bordered, rounded card whose rows are separated by hairlines.
pub fn card(p: OxidePalette, rows: Vec<AnyElement>) -> AnyElement {
    v_flex()
        .w_full()
        .rounded(px(10.0))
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
        .gap_x(px(16.0))
        .px(px(16.0))
        .py(px(14.0))
        .child(label)
        .child(controls)
        .into_any_element()
}

/// A row without a controls column (stacked content, messages).
pub fn block(content: impl IntoElement) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(14.0))
        .child(content)
        .into_any_element()
}

/// The right-hand controls of a row.
pub fn controls() -> gpui_kit::Div {
    h_flex().flex_none().items_center().gap(px(8.0))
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
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text)
                .child(title.into()),
        )
        .when_some(note, |col, note| col.child(note_text(p, note, max_note)))
}

/// A muted 12 px paragraph (the `.settings-note` class).
pub fn note_text(p: OxidePalette, text: impl Into<SharedString>, max_width: f32) -> gpui_kit::Div {
    div()
        .max_w(px(max_width))
        .text_size(px(12.0))
        .line_height(relative(1.6))
        .text_color(p.text_muted)
        .child(text.into())
}

pub fn error_text(p: OxidePalette, text: impl Into<SharedString>) -> gpui_kit::Div {
    div()
        .text_size(px(12.0))
        .line_height(relative(1.5))
        .text_color(p.error)
        .child(text.into())
}

/// A small heading above a card (Indentation, Display, CLI tools...).
pub fn group_title(p: OxidePalette, text: impl Into<SharedString>) -> AnyElement {
    div()
        .mt(px(12.0))
        .mb(px(2.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text_muted)
        .child(text.into())
        .into_any_element()
}

/// Native toggle switch styled with the active palette's accent color.
pub fn switch(
    p: OxidePalette,
    id: impl Into<ElementId>,
    on: bool,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    let a11y_id = id.to_string();
    Switch::new(id)
        .accessibility_id(a11y_id)
        .checked(on)
        .small()
        .color(p.accent)
        .on_click(move |next, window, cx| on_toggle(*next, window, cx))
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Normal,
    Primary,
}

/// Native small action button: 24 px tall, 12 px text, 6 px radius.
#[allow(clippy::too_many_arguments)]
pub fn button(
    p: OxidePalette,
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    kind: ButtonKind,
    disabled: bool,
    on_click: ClickHandler,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = id.into();
    let focus = button_focus_handle(id.clone(), window, cx);
    let primary = kind == ButtonKind::Primary;
    let pressed_bg = if primary {
        p.accent_pressed
    } else {
        p.element_active
    };
    let btn = Button::new(id)
        .small()
        .rounded(ButtonRounded::Size(px(6.0)))
        .label(text)
        .track_focus(&focus)
        .disabled(disabled)
        .active(move |style| style.bg(pressed_bg))
        .on_click(move |ev, window, cx| on_click(ev, window, cx));
    let btn = if primary { btn.primary() } else { btn };
    btn.into_any_element()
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
        .h(px(22.0))
        .px(px(8.0))
        .py_0()
        .gap(px(5.0))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .when_some(icon, |el, icon| {
            el.child(icon.size(px(13.0)).text_color(fg))
        })
        .child(text.into())
        .into_any_element()
}
