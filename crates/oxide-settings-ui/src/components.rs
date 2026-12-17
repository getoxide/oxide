//! Presentational pieces of the Settings page: cards, rows, switches, buttons and status pills.

use std::rc::Rc;

use gpui_kit::component::tag::Tag;
use gpui_kit::component::{Icon, ThemeStyled as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, Window, div, px, relative,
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

pub fn switch_focus_handle(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    let id = id.into();
    keyed_focus_handle(
        SharedString::from(format!("settings-switch-focus-{id:?}")),
        window,
        cx,
    )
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

/// Switch pill dimensions: 32 x 18 px with a 14 px knob.
const SWITCH_W: f32 = 32.0;
const SWITCH_H: f32 = 18.0;
const KNOB: f32 = 14.0;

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

/// The pill switch: dark track with a white knob, accent track when on.
pub fn switch(
    p: OxidePalette,
    id: impl Into<ElementId>,
    on: bool,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = id.into();
    let focus = switch_focus_handle(id.clone(), window, cx);
    let focused = focus.is_focused(window);
    let on_toggle = Rc::new(on_toggle);
    let on_toggle_key = Rc::clone(&on_toggle);
    div()
        .id(id)
        .test_support()
        .track_focus(&focus)
        .relative()
        .flex_none()
        .w(px(SWITCH_W))
        .h(px(SWITCH_H))
        .rounded_full()
        .cursor_pointer()
        .bg(if on { p.accent } else { p.element })
        .hover(move |s| s.bg(if on { p.accent_hover } else { p.element_hover }))
        .active(move |s| {
            s.bg(if on {
                p.accent_pressed
            } else {
                p.element_active
            })
        })
        .when(focused, |el| el.focus_ring_style(window, cx))
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let no_mods = !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.alt
                && !ev.keystroke.modifiers.shift;
            if no_mods && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                on_toggle_key(!on, window, cx);
                cx.stop_propagation();
            }
        })
        .child(
            div()
                .absolute()
                .top(px((SWITCH_H - KNOB) / 2.0))
                .left(px(if on { SWITCH_W - KNOB - 2.0 } else { 2.0 }))
                .size(px(KNOB))
                .rounded_full()
                .bg(p.text_bright)
                .shadow_sm(),
        )
        .on_click(move |_, window, cx| on_toggle(!on, window, cx))
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Normal,
    Primary,
}

/// The `.btn.sm` button: 24 px tall, 12 px text, 6 px radius.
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
    let primary = kind == ButtonKind::Primary;
    let (bg, hover, pressed, border, fg) = if primary {
        (
            p.accent,
            p.accent_hover,
            p.accent_pressed,
            p.accent,
            p.accent_foreground,
        )
    } else {
        (
            p.elevated,
            p.element_hover,
            p.element_active,
            p.element_border,
            p.text,
        )
    };
    let id = id.into();
    let mut el = h_flex()
        .id(id.clone())
        .test_support()
        .flex_none()
        .h(px(24.0))
        .px(px(8.0))
        .gap(px(4.0))
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(12.0))
        .text_color(fg)
        .font_weight(if primary {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .child(text.into());
    if disabled {
        el = el.opacity(0.5);
    } else {
        let focus = button_focus_handle(id, window, cx);
        let focused = focus.is_focused(window);
        let on_click = Rc::new(on_click);
        let on_click_key = Rc::clone(&on_click);
        el = el
            .track_focus(&focus)
            .cursor_pointer()
            .hover(move |s| {
                s.bg(hover)
                    .border_color(if primary { hover } else { border })
            })
            .active(move |s| s.bg(pressed))
            .when(focused, |el| el.focus_ring_style(window, cx))
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                let no_mods = !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.shift;
                if no_mods && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    on_click_key(&ClickEvent::default(), window, cx);
                    cx.stop_propagation();
                }
            });
        el = el.on_click(move |ev, window, cx| on_click(ev, window, cx));
    }
    el.into_any_element()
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
