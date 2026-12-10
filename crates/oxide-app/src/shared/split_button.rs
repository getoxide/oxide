//! Split button: a main action with an attached menu of variants, used by Issue Close and PR
//! Merge. Both halves are buttons, so Tab reaches them and Enter or Space activates them; the
//! menu is a [`PopupMenu`], which owns ↑/↓ navigation, Enter and Escape.

use std::rc::Rc;

use gpui_kit::component::button::{
    Button, ButtonCustomVariant, ButtonRounded, ButtonVariants as _,
};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, Context, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, Styled as _, TestSupportExt as _, Window, div, px,
};

use crate::assets::LucideIcon;
use crate::shared::loading::MaterialSpinner;
use crate::theme::OxideTheme;

pub type SplitButtonAction = Rc<dyn Fn(&mut Window, &mut App)>;
pub type SplitButtonMenu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// How much the split button weighs in its region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitButtonTone {
    /// The region's commit (Merge).
    Primary,
    /// An ordinary command that is not the region's commit (Close issue).
    Neutral,
    /// A primary action that goes against advice (merging while blocked).
    Risky,
}

pub struct SplitButtonProps {
    pub id_prefix: SharedString,
    pub label: SharedString,
    pub icon: Option<LucideIcon>,
    pub disabled: bool,
    pub loading: bool,
    pub menu_disabled: bool,
    pub tone: SplitButtonTone,
    pub tooltip: Option<SharedString>,
    /// Accessible name of the menu toggle, which shows only a chevron.
    pub menu_label: SharedString,
    pub on_click: SplitButtonAction,
    pub menu: SplitButtonMenu,
}

/// Renders a split button: the main action on the left, a 1px divider, and the menu toggle
/// on the right.
pub fn render_split_button(props: SplitButtonProps, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let prefix = props.id_prefix;
    let tone = props.tone;

    let risky_variant = || {
        ButtonCustomVariant::new(cx)
            .color(palette.element)
            .foreground(palette.text_bright)
            .hover(palette.tint(palette.danger, 0.14))
            .active(palette.tint(palette.danger, 0.24))
    };
    let (border_col, divider_col, fg_col) = match tone {
        SplitButtonTone::Primary => (
            palette.accent,
            palette.tint(palette.accent_foreground, 0.30),
            palette.accent_foreground,
        ),
        SplitButtonTone::Neutral => (palette.border, palette.border, palette.text_bright),
        SplitButtonTone::Risky => (
            palette.danger,
            palette.tint(palette.danger, 0.55),
            palette.text_bright,
        ),
    };
    let inner_radius = (theme.radius - px(1.0)).max(px(0.0));
    let on_click = Rc::clone(&props.on_click);

    let with_tone = |btn: Button| match tone {
        SplitButtonTone::Primary => btn.primary(),
        SplitButtonTone::Neutral => btn,
        SplitButtonTone::Risky => btn.custom(risky_variant()),
    };

    let label = props.label;
    let main_btn = with_tone(
        Button::new(SharedString::from(format!("{prefix}-main")))
            .w_full()
            .h(px(32.0))
            .rounded(ButtonRounded::Size(inner_radius))
            .disabled(props.disabled || props.loading),
    )
    .when_some(props.tooltip, |btn, tip| btn.tooltip(tip))
    .map(|btn| {
        if props.loading {
            btn.accessibility_label(label.clone())
                .child(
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
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                )
        } else {
            btn.when_some(props.icon, |btn, icon| btn.icon(icon))
                .label(label)
        }
    })
    .on_click(move |_, window, cx| on_click(window, cx));

    let toggle_btn = with_tone(
        Button::new(SharedString::from(format!("{prefix}-toggle")))
            .rounded(ButtonRounded::Size(inner_radius))
            .w(px(30.0))
            .h(px(32.0))
            .disabled(props.menu_disabled)
            .accessibility_label(props.menu_label)
            .icon(IconName::ChevronDown),
    );
    let right_part = if props.menu_disabled {
        toggle_btn.into_any_element()
    } else {
        let menu = props.menu;
        toggle_btn
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |m, window, cx| {
                menu(m.min_w(px(300.0)), window, cx)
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
        .child(div().flex_1().min_w_0().child(main_btn))
        .child(div().w(px(1.0)).h(px(32.0)).bg(divider_col).flex_shrink_0())
        .child(right_part)
        .into_any_element()
}

/// One rich option of a [`render_split_button`] menu: a bold title over muted help text.
/// The menu draws the check mark of the current choice.
pub fn split_menu_item(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    help: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    on_select: SplitButtonAction,
) -> PopupMenuItem {
    let id: SharedString = id.into();
    let title: SharedString = title.into();
    let help: SharedString = help.into();
    let a11y = title.clone();
    PopupMenuItem::element(move |_, cx| {
        let palette = OxideTheme::read(cx).palette;
        v_flex()
            .id(id.clone())
            .test_support()
            .flex_1()
            .min_w_0()
            .py_1()
            .gap(px(2.0))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.text_bright)
                    .child(title.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child(help.clone()),
            )
    })
    .accessibility_label(a11y)
    .checked(checked)
    .disabled(disabled)
    .on_click(move |_, window, cx| on_select(window, cx))
}
