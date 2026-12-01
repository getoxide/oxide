//! Upstream-style SplitButton with attached Popover menu for Issue Close and PR Merge.

use std::rc::Rc;

use gpui_kit::component::button::{
    Button, ButtonCustomVariant, ButtonRounded, ButtonVariants as _,
};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::assets::LucideIcon;
use crate::theme::OxideTheme;

pub type SplitButtonAction = Rc<dyn Fn(&mut Window, &mut App)>;
pub type SplitButtonMenuBuilder = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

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
}

/// Renders an upstream-style split button: primary (or risky) main action on the left,
/// 1px divider, and attached chevron popover menu on the right.
pub fn render_split_button(props: SplitButtonProps, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let prefix = props.id_prefix;

    let variant = if props.risky {
        ButtonCustomVariant::new(cx)
            .color(palette.element)
            .foreground(palette.text_bright)
            .hover(palette.tint(palette.danger, 0.14))
            .active(palette.tint(palette.danger, 0.24))
    } else {
        ButtonCustomVariant::new(cx)
            .color(palette.accent)
            .foreground(palette.accent_foreground)
            .hover(palette.accent_hover)
            .active(palette.accent_pressed)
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

    let main_btn = Button::new(SharedString::from(format!("{prefix}-main")))
        .custom(variant)
        .rounded(ButtonRounded::None)
        .w_full()
        .h(px(32.0))
        .loading(props.loading)
        .disabled(props.disabled)
        .label(props.label)
        .when_some(props.icon, |b, ic| b.icon(ic))
        .when_some(props.tooltip, |b, tip| b.tooltip(tip))
        .on_click(move |_, window, cx| on_click(window, cx));

    let toggle_btn = Button::new(SharedString::from(format!("{prefix}-toggle")))
        .custom(variant)
        .rounded(ButtonRounded::None)
        .w(px(30.0))
        .h(px(32.0))
        .disabled(props.menu_disabled)
        .icon(IconName::ChevronDown);

    let right_part = if props.menu_disabled {
        toggle_btn.into_any_element()
    } else {
        Popover::new(SharedString::from(format!("{prefix}-popover")))
            .anchor(Anchor::BottomRight)
            .trigger(toggle_btn)
            .content(move |_, window, cx| {
                v_flex()
                    .w(px(300.0))
                    .gap_1()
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
        .overflow_hidden()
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
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let title_str: SharedString = title.into();
    let help_str: SharedString = help.into();

    h_flex()
        .id(id.into())
        .w_full()
        .p_2()
        .gap_2()
        .items_start()
        .rounded(theme.radius)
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
            el.cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(active_bg))
                .on_click(move |_, window, cx| on_select(window, cx))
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
