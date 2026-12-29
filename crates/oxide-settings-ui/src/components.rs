//! Presentational pieces of the Settings page: rows of a card, switches, choices side by side,
//! buttons and status pills. Sizes are in rems, so they follow the interface font size.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, ThemeStyled as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement, Styled, StyledText, TestSupportExt as _, Toggled, Window, div, px,
    relative, rems,
};

use oxide_ui::theme::{OxidePalette, with_alpha};

use crate::catalogue::Query;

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

/// Where a row sits in its card, which decides the edges it draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub first: bool,
    pub last: bool,
}

/// One row of a card. Rows are drawn one by one, not inside a card element, so the page can scroll
/// to any of them.
pub fn card_row(p: OxidePalette, place: Place, content: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .bg(p.surface)
        .border_color(p.border)
        .border_x_1()
        .border_t_1()
        .when(place.first, |row| row.rounded_t(rems(0.625)))
        .when(place.last, |row| row.rounded_b(rems(0.625)).border_b_1())
        .px(rems(1.0))
        .py(rems(0.75))
        .child(content)
        .into_any_element()
}

/// Label on the left, controls on the right; the controls move under the label when there is no
/// room for both.
pub fn row(label: impl IntoElement, controls: impl IntoElement) -> AnyElement {
    h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x(rems(1.0))
        .gap_y(rems(0.5))
        .child(label)
        .child(controls)
        .into_any_element()
}

/// The right-hand controls of a row.
pub fn controls() -> Div {
    h_flex()
        .max_w_full()
        .flex_wrap()
        .items_center()
        .gap(rems(0.5))
}

/// The left-hand side of a row: the option's name with whatever explains it under it.
pub fn label(p: OxidePalette, title: impl IntoElement) -> Div {
    v_flex().flex_1().min_w(rems(13.0)).gap(rems(0.125)).child(
        div()
            .text_size(rems(0.8125))
            .line_height(relative(1.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.text)
            .child(title),
    )
}

/// A muted paragraph.
pub fn note_text(p: OxidePalette, text: impl IntoElement) -> Div {
    div()
        .text_size(rems(0.75))
        .line_height(relative(1.5))
        .text_color(p.text_muted)
        .child(text)
}

pub fn error_text(p: OxidePalette, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(rems(0.75))
        .line_height(relative(1.5))
        .text_color(p.error)
        .child(text.into())
}

/// A small line of code or a path.
pub fn code_text(p: OxidePalette, text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(rems(0.6875))
        .line_height(relative(1.5))
        .font_family(SharedString::from(oxide_ui::theme::DEFAULT_MONO_FONT))
        .text_color(p.text_muted)
        .child(text.into())
}

/// `text` with the parts a search matched marked by a tint and by weight.
pub fn highlighted(p: OxidePalette, text: impl Into<SharedString>, query: &Query) -> AnyElement {
    let text = text.into();
    let marks = query.highlights(&text);
    if marks.is_empty() {
        return text.into_any_element();
    }
    let style = HighlightStyle {
        color: Some(p.text_bright),
        background_color: Some(p.tint(p.warning, 0.3)),
        ..HighlightStyle::default()
    };
    StyledText::new(text)
        .with_highlights(marks.into_iter().map(|range| (range, style)))
        .into_any_element()
}

/// Called with the index of the choice the user picked.
pub type OnPick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Where an arrow key moves from choice `index` of `count`; `None` leaves the key to the page.
fn step_choice(key: &str, index: usize, count: usize) -> Option<usize> {
    match key {
        "left" | "up" => index.checked_sub(1),
        "right" | "down" => (index + 1 < count).then_some(index + 1),
        "home" => Some(0),
        "end" => count.checked_sub(1),
        "enter" | "space" => Some(index),
        _ => None,
    }
}

/// Whether `focus` is held and the keyboard is in use, so a click leaves no ring behind.
pub fn focus_shows(focus: &FocusHandle, window: &Window) -> bool {
    focus.is_focused(window) && window.last_input_was_keyboard()
}

/// Makes `element` choice `index` of a group: a radio button that a click, Enter or Space picks and
/// the arrow keys move from. The group is one Tab stop, on the picked choice.
pub fn wire_choice<E: StatefulInteractiveElement + Styled>(
    element: E,
    index: usize,
    focus: &[FocusHandle],
    selected: Option<usize>,
    name: SharedString,
    on_pick: &OnPick,
) -> E {
    let handles = focus.to_vec();
    let tab_stop = selected.unwrap_or(0) == index;
    let clicked = Rc::clone(on_pick);
    let on_pick = Rc::clone(on_pick);
    element
        .role(Role::RadioButton)
        .aria_label(name)
        .aria_toggled(if selected == Some(index) {
            Toggled::True
        } else {
            Toggled::False
        })
        .aria_position_in_set(index + 1)
        .aria_size_of_set(focus.len())
        .track_focus(&focus[index].clone().tab_stop(tab_stop))
        .cursor_pointer()
        .on_click(move |event, window, cx| {
            if matches!(event, ClickEvent::Mouse(_)) {
                clicked(index, window, cx);
            }
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            if let Some(next) = step_choice(&event.keystroke.key, index, handles.len()) {
                on_pick(next, window, cx);
                handles[next].focus(window, cx);
                cx.stop_propagation();
            }
        })
}

/// Two to five short choices side by side. `focus` holds one handle per choice.
#[allow(clippy::too_many_arguments)]
pub fn choice_group(
    p: OxidePalette,
    id: impl Into<SharedString>,
    name: impl Into<SharedString>,
    labels: &[&'static str],
    selected: Option<usize>,
    focus: &[FocusHandle],
    query: &Query,
    on_pick: &OnPick,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let id = id.into();
    h_flex()
        .id(id.clone())
        .test_support()
        .role(Role::RadioGroup)
        .aria_label(name)
        .flex_wrap()
        .gap(rems(0.125))
        .p(rems(0.125))
        .rounded(rems(0.5))
        .border_1()
        .border_color(p.border)
        .bg(p.background)
        .children(labels.iter().enumerate().map(|(index, label)| {
            let picked = selected == Some(index);
            let segment = h_flex()
                .id(SharedString::from(format!("{id}-{index}")))
                .test_support()
                .min_h(rems(1.5))
                .px(rems(0.625))
                .items_center()
                .justify_center()
                .rounded(rems(0.375))
                .text_size(rems(0.75))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if picked { p.text_bright } else { p.text_muted })
                .when(picked, |segment| segment.bg(p.element))
                .when(!picked, |segment| {
                    segment.hover(move |style| style.bg(p.element_hover).text_color(p.text))
                })
                .active(move |style| style.bg(p.element_active))
                .child(highlighted(p, *label, query));
            wire_choice(
                segment,
                index,
                focus,
                selected,
                SharedString::from(*label),
                on_pick,
            )
            .when(focus_shows(&focus[index], window), |segment| {
                segment.focus_ring_style(window, cx)
            })
        }))
        .into_any_element()
}

/// Native toggle switch styled with the active palette's accent color. `name` is what a screen
/// reader calls it.
pub fn switch(
    p: OxidePalette,
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    on: bool,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    let a11y_id = id.to_string();
    Switch::new(id)
        .accessibility_id(a11y_id)
        .accessibility_label(name)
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

/// What a button shows and, where that alone would not tell it from others like it, its name for a
/// screen reader.
pub struct ButtonText {
    label: SharedString,
    name: Option<SharedString>,
}

impl ButtonText {
    pub fn named(label: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            name: Some(name.into()),
        }
    }
}

impl<T: Into<SharedString>> From<T> for ButtonText {
    fn from(label: T) -> Self {
        Self {
            label: label.into(),
            name: None,
        }
    }
}

/// Native small action button.
#[allow(clippy::too_many_arguments)]
pub fn button(
    p: OxidePalette,
    id: impl Into<ElementId>,
    text: impl Into<ButtonText>,
    kind: ButtonKind,
    disabled: bool,
    on_click: ClickHandler,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = id.into();
    let text = text.into();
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
        .label(text.label)
        .when_some(text.name, Button::accessibility_label)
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

/// A capsule with a short state and an optional leading icon.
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
        .px(rems(0.5))
        .py_0()
        .gap(rems(0.25))
        .text_size(rems(0.71875))
        .font_weight(FontWeight::MEDIUM)
        .when_some(icon, |el, icon| {
            el.child(icon.size(rems(0.8125)).text_color(fg))
        })
        .child(text.into())
        .into_any_element()
}
