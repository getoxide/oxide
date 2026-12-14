//! Upstream-style SplitButton with attached Popover menu for Issue Close and PR Merge.

use std::rc::Rc;

use gpui_kit::component::button::{
    Button, ButtonCustomVariant, ButtonRounded, ButtonVariants as _,
};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    ThemeStyled as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, ClickEvent, InteractiveElement as _, IntoElement as _, KeyDownEvent,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};

use crate::assets::LucideIcon;
use crate::shared::loading::MaterialSpinner;
use crate::theme::OxideTheme;

pub type SplitButtonAction = Rc<dyn Fn(&mut Window, &mut App)>;
pub type SplitButtonMenuBuilder = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;
pub type SplitButtonOpenChange = Rc<dyn Fn(bool, &mut Window, &mut App)>;

pub struct SplitButtonProps {
    pub id_prefix: SharedString,
    pub label: SharedString,
    pub icon: Option<LucideIcon>,
    pub disabled: bool,
    pub loading: bool,
    pub menu_disabled: bool,
    pub risky: bool,
    pub tooltip: Option<SharedString>,
    pub on_click: SplitButtonAction,
    pub menu_content: SplitButtonMenuBuilder,
    pub menu_open: Option<bool>,
    pub on_menu_open_change: Option<SplitButtonOpenChange>,
}

/// Renders an upstream-style split button: primary (or risky) main action on the left,
/// 1px divider, and attached chevron popover menu on the right.
pub fn render_split_button(
    props: SplitButtonProps,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let prefix = props.id_prefix;

    let (bg_col, hover_col, active_col, fg_col) = if props.risky {
        (
            palette.element,
            palette.tint(palette.danger, 0.14),
            palette.tint(palette.danger, 0.24),
            palette.text_bright,
        )
    } else {
        (
            palette.accent,
            palette.accent_hover,
            palette.accent_pressed,
            palette.accent_foreground,
        )
    };
    let border_col = if props.risky {
        palette.danger
    } else {
        palette.accent
    };
    let divider_col = if props.risky {
        palette.tint(palette.danger, 0.55)
    } else {
        palette.tint(palette.accent_foreground, 0.30)
    };

    let on_click = Rc::clone(&props.on_click);
    let menu_content = Rc::clone(&props.menu_content);
    let main_disabled = props.disabled || props.loading;
    let main_focus = window
        .use_keyed_state(
            SharedString::from(format!("{prefix}-main-focus")),
            cx,
            |_, cx| cx.focus_handle().tab_stop(true),
        )
        .read(cx)
        .clone();
    let popover_focus = window
        .use_keyed_state(
            SharedString::from(format!("{prefix}-popover-focus")),
            cx,
            |_, cx| cx.focus_handle(),
        )
        .read(cx)
        .clone();
    let main_focused = !main_disabled && main_focus.is_focused(window);
    let theme = cx.theme();
    let inner_radius = (theme.radius - px(1.0)).max(px(0.0));

    let main_btn = h_flex()
        .id(SharedString::from(format!("{prefix}-main")))
        .test_support()
        .w_full()
        .h(px(32.0))
        .px_2p5()
        .gap_1p5()
        .items_center()
        .justify_center()
        .rounded_l(inner_radius)
        .bg(bg_col)
        .text_sm()
        .font_medium()
        .text_color(fg_col)
        .when(main_disabled, |el| el.opacity(0.55))
        .when(!main_disabled, |el| {
            wire_activatable(
                el.track_focus(&main_focus)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_col))
                    .active(move |s| s.bg(active_col))
                    .when(main_focused, |el| el.focus_ring_style(window, cx)),
                Rc::clone(&on_click),
            )
        })
        .when_some(props.tooltip, |el, tip| {
            el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .when(props.loading, |el| {
            el.child(
                div()
                    .id(SharedString::from(format!("{prefix}-loading")))
                    .test_support()
                    .flex_shrink_0()
                    .child(
                        MaterialSpinner::new(SharedString::from(format!("{prefix}-spinner")))
                            .with_size(px(14.0))
                            .color(fg_col),
                    ),
            )
        })
        .when(!props.loading, |el| {
            el.when_some(props.icon, |el, ic| {
                el.child(Icon::new(ic).size(px(14.0)).text_color(fg_col))
            })
        })
        .child(props.label);

    let toggle_btn = {
        let btn = Button::new(SharedString::from(format!("{prefix}-toggle")))
            .rounded(ButtonRounded::Size(inner_radius))
            .w(px(30.0))
            .h(px(32.0))
            .disabled(props.menu_disabled)
            .icon(IconName::ChevronDown);
        if props.risky {
            btn.custom(
                ButtonCustomVariant::new(cx)
                    .color(bg_col)
                    .foreground(fg_col)
                    .hover(hover_col)
                    .active(active_col),
            )
        } else {
            btn.primary()
        }
    };

    let right_part = if props.menu_disabled {
        toggle_btn.into_any_element()
    } else {
        let popover_focus_content = popover_focus.clone();
        Popover::new(SharedString::from(format!("{prefix}-popover")))
            .anchor(Anchor::BottomRight)
            .track_focus(&popover_focus)
            .when_some(props.menu_open, |p, open| p.open(open))
            .when_some(props.on_menu_open_change, |p, cb| {
                p.on_open_change(move |open, window, cx| cb(*open, window, cx))
            })
            .trigger(toggle_btn)
            .content(move |_, window, cx| {
                v_flex()
                    .w(px(300.0))
                    .gap_1()
                    .track_focus(&popover_focus_content)
                    .on_key_down(|ev, window, cx| match ev.keystroke.key.as_str() {
                        "down" => {
                            window.focus_next(cx);
                            cx.stop_propagation();
                        }
                        "up" => {
                            window.focus_prev(cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    })
                    .child(menu_content(window, cx))
            })
            .into_any_element()
    };

    h_flex()
        .w_full()
        .min_w_0()
        .items_stretch()
        .rounded(theme.radius)
        .border_1()
        .border_color(border_col)
        .bg(bg_col)
        .child(div().flex_1().min_w_0().child(main_btn))
        .child(div().w(px(1.0)).h(px(32.0)).bg(divider_col).flex_shrink_0())
        .child(right_part)
        .into_any_element()
}

/// Renders one rich option row inside a [`render_split_button`] menu (bold title, muted help text,
/// optional checkmark and accent highlight).
#[allow(clippy::too_many_arguments)]
pub fn render_split_menu_item(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    help: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    risky: bool,
    on_select: SplitButtonAction,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let id_str: SharedString = id.into();
    let title_str: SharedString = title.into();
    let help_str: SharedString = help.into();
    let item_focus = window
        .use_keyed_state(
            SharedString::from(format!("{id_str}-focus")),
            cx,
            |_, cx| cx.focus_handle().tab_stop(true),
        )
        .read(cx)
        .clone();
    let item_focused = !disabled && item_focus.is_focused(window);
    let radius = cx.theme().radius;

    h_flex()
        .id(id_str)
        .test_support()
        .w_full()
        .p_2()
        .gap_2()
        .items_start()
        .rounded(radius)
        .when(checked, |el| el.bg(palette.tint(palette.accent, 0.12)))
        .when(disabled, |el| el.opacity(0.55))
        .when(!disabled, |el| {
            let hover_bg = if risky {
                palette.tint(palette.danger, 0.12)
            } else {
                palette.element_hover
            };
            let active_bg = if risky {
                palette.tint(palette.danger, 0.22)
            } else {
                palette.element_active
            };
            wire_activatable(
                el.track_focus(&item_focus)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(active_bg))
                    .when(item_focused, |el| {
                        el.bg(hover_bg).focus_ring_style(window, cx)
                    }),
                on_select,
            )
        })
        .child(
            div()
                .w(px(14.0))
                .pt(px(2.0))
                .flex_shrink_0()
                .when(checked, |el| {
                    el.child(
                        Icon::new(IconName::Check)
                            .xsmall()
                            .text_color(palette.text_accent),
                    )
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(if risky && !disabled {
                            palette.error
                        } else {
                            palette.text_bright
                        })
                        .child(title_str),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.text_muted)
                        .child(help_str),
                ),
        )
        .into_any_element()
}

fn wire_activatable<E: gpui_kit::StatefulInteractiveElement>(
    el: E,
    action: SplitButtonAction,
) -> E {
    let on_key = Rc::clone(&action);
    el.on_key_down(move |ev: &KeyDownEvent, window, cx| {
        let m = &ev.keystroke.modifiers;
        let plain = !m.control && !m.platform && !m.alt && !m.shift;
        if plain && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
            on_key(window, cx);
            cx.stop_propagation();
        }
    })
    .on_click(move |ev, window, cx| {
        if matches!(ev, ClickEvent::Mouse(_)) {
            action(window, cx);
        }
    })
}
