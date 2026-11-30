//! Platform-adapted window titlebar and chrome built on `gpui-kit`'s [`TitleBar`].

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _, StyledExt as _, TitleBar, h_flex,
};
use gpui_kit::{InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div, px};

use crate::shortcuts::{ShortcutActionId, ShortcutsGlobal};

pub type TitlebarAction = Box<dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App) + 'static>;

pub struct TitlebarProps<'a> {
    pub sidebar_visible: bool,
    pub dock_visible: bool,
    pub error_text: Option<&'a str>,
    pub update_available_version: Option<&'a str>,
    pub on_toggle_sidebar: TitlebarAction,
    pub on_toggle_dock: TitlebarAction,
    pub on_click_update: TitlebarAction,
    pub on_close_window: TitlebarAction,
}

/// Renders the native-feeling custom titlebar across macOS, Linux, and Windows.
pub fn render_titlebar(props: TitlebarProps<'_>, cx: &gpui_kit::App) -> impl IntoElement {
    let shortcuts = cx.global::<ShortcutsGlobal>();
    let show_sidebar_tip =
        shortcuts.title_with_shortcut("Show sidebar", ShortcutActionId::ToggleSidebar);
    let toggle_dock_tip =
        shortcuts.title_with_shortcut("Issues and Pull request", ShortcutActionId::ToggleTools);

    let on_toggle_sidebar = std::rc::Rc::new(props.on_toggle_sidebar);
    let on_toggle_dock = std::rc::Rc::new(props.on_toggle_dock);
    let on_click_update = std::rc::Rc::new(props.on_click_update);
    let on_close_window = std::rc::Rc::new(props.on_close_window);

    let mut bar = TitleBar::new()
        .bg(cx.theme().title_bar)
        .border_b_1()
        .border_color(cx.theme().title_bar_border);

    if cfg!(target_os = "linux") {
        let on_close = on_close_window.clone();
        bar = bar.on_close_window(move |_, window, cx| {
            on_close(window, cx);
        });
    }

    bar.child(
        h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .when(!props.sidebar_visible, |row| {
                        let on_toggle = on_toggle_sidebar.clone();
                        row.child(
                            Button::new("titlebar-show-sidebar")
                                .ghost()
                                .small()
                                .icon(IconName::PanelLeftOpen)
                                .tooltip(show_sidebar_tip)
                                .on_click(move |_, window, cx| {
                                    on_toggle(window, cx);
                                }),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().muted_foreground)
                            .child(if cfg!(debug_assertions) {
                                "Oxide Dev"
                            } else {
                                "Oxide"
                            }),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .when_some(props.error_text, |row, err| {
                        row.child(
                            div()
                                .id("titlebar-error")
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .max_w(px(320.))
                                .truncate()
                                .child(err.to_string()),
                        )
                    })
                    .when_some(props.update_available_version, |row, version| {
                        let on_update = on_click_update.clone();
                        row.child(
                            Button::new("titlebar-update")
                                .primary()
                                .xsmall()
                                .label(format!("Update {version}"))
                                .on_click(move |_, window, cx| {
                                    on_update(window, cx);
                                }),
                        )
                    })
                    .child({
                        let on_dock = on_toggle_dock.clone();
                        Button::new("titlebar-toggle-dock")
                            .ghost()
                            .small()
                            .selected(props.dock_visible)
                            .icon(if props.dock_visible {
                                IconName::PanelRightClose
                            } else {
                                IconName::PanelRightOpen
                            })
                            .tooltip(toggle_dock_tip)
                            .on_click(move |_, window, cx| {
                                on_dock(window, cx);
                            })
                    }),
            ),
    )
}

use gpui_kit::prelude::FluentBuilder as _;
