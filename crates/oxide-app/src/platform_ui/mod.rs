//! Platform-adapted window titlebar and chrome built on `gpui-kit`'s [`TitleBar`].

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    StyledExt as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::assets::LucideIcon;
use crate::shortcuts::{ShortcutActionId, ShortcutsGlobal};

/// Trailing inset of the macOS titlebar buttons, matching the traffic lights' leading margin.
const TRAILING_INSET: f32 = 10.0;

pub type TitlebarAction = Box<dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App) + 'static>;

pub struct TitlebarProps<'a> {
    pub sidebar_visible: bool,
    pub settings_open: bool,
    pub dock_visible: bool,
    pub error_text: Option<&'a str>,
    pub update_available_version: Option<&'a str>,
    pub update_installing: bool,
    pub menu_bar: Option<Entity<AppMenuBar>>,
    pub on_toggle_sidebar: TitlebarAction,
    pub on_toggle_settings: TitlebarAction,
    pub on_toggle_dock: TitlebarAction,
    pub on_click_update: TitlebarAction,
    pub on_dismiss_error: TitlebarAction,
    pub on_close_window: TitlebarAction,
}

/// Renders the native-feeling custom titlebar across macOS, Linux, and Windows.
pub fn render_titlebar(props: TitlebarProps<'_>, cx: &gpui_kit::App) -> impl IntoElement {
    let shortcuts = cx.global::<ShortcutsGlobal>();
    let show_sidebar_tip =
        shortcuts.title_with_shortcut("Show sidebar", ShortcutActionId::ToggleSidebar);
    let open_settings_tip =
        shortcuts.title_with_shortcut("Settings", ShortcutActionId::OpenSettings);
    let toggle_dock_tip =
        shortcuts.title_with_shortcut("Issues and Pull requests", ShortcutActionId::ToggleTools);

    let on_toggle_sidebar = Rc::new(props.on_toggle_sidebar);
    let on_toggle_settings = Rc::new(props.on_toggle_settings);
    let on_toggle_dock = Rc::new(props.on_toggle_dock);
    let on_click_update = Rc::new(props.on_click_update);
    let on_dismiss_error = Rc::new(props.on_dismiss_error);
    let on_close_window = Rc::new(props.on_close_window);

    let mut bar = TitleBar::new()
        .when(cfg!(target_os = "macos"), |b| b.h(px(40.0)))
        .bg(cx.theme().title_bar)
        .border_b_1()
        .border_color(cx.theme().title_bar_border);

    if !cfg!(target_os = "macos") {
        let on_close = on_close_window.clone();
        bar = bar.on_close_window(move |_, window, cx| {
            on_close(window, cx);
        });
    }

    bar.child(
        h_flex()
            .w_full()
            .h_full()
            // gpui-kit pads only the leading edge (for the traffic lights). On macOS nothing
            // follows our trailing buttons, so inset them to mirror the traffic lights' margin;
            // elsewhere the window controls sit to the right and provide the separation.
            .when(cfg!(target_os = "macos"), |row| row.pr(px(TRAILING_INSET)))
            .justify_between()
            .items_center()
            .gap_2()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap_2()
                    .when(!props.sidebar_visible, |row| {
                        let on_toggle = on_toggle_sidebar.clone();
                        row.child(
                            Button::new("titlebar-show-sidebar")
                                .ghost()
                                .small()
                                .size(px(26.0))
                                .occlude()
                                .icon(Icon::new(IconName::PanelLeftOpen).size(px(16.0)))
                                .tooltip(show_sidebar_tip)
                                .on_click(move |_, window, cx| {
                                    on_toggle(window, cx);
                                }),
                        )
                    })
                    .when(!cfg!(target_os = "macos"), |row| {
                        row.when_some(props.menu_bar.clone(), |r, menu| {
                            r.child(div().flex_1().min_w_0().h_full().child(menu))
                        })
                    }),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .when_some(props.error_text, |row, err| {
                        let on_dismiss = on_dismiss_error.clone();
                        let err_str = err.to_string();
                        row.child(
                            h_flex()
                                .id("titlebar-error")
                                .occlude()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py_0p5()
                                .rounded(cx.theme().radius)
                                .bg(cx.theme().danger.opacity(0.12))
                                .child(
                                    div()
                                        .id("titlebar-error-text")
                                        .text_xs()
                                        .text_color(cx.theme().danger)
                                        .max_w(px(320.))
                                        .truncate()
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(
                                                err_str.clone(),
                                            )
                                            .build(window, cx)
                                        })
                                        .child(err.to_string()),
                                )
                                .child(
                                    Button::new("titlebar-error-dismiss")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(move |_, window, cx| {
                                            on_dismiss(window, cx);
                                        }),
                                ),
                        )
                    })
                    .when_some(props.update_available_version, |row, version| {
                        let on_update = on_click_update.clone();
                        let version_owned = version.to_string();
                        row.child(
                            Popover::new("titlebar-update-popover")
                                .trigger(
                                    Button::new("titlebar-update")
                                        .primary()
                                        .xsmall()
                                        .occlude()
                                        .label(format!("Update {version}")),
                                )
                                .content(move |_, _, cx| {
                                    let on_install = on_update.clone();
                                    v_flex()
                                        .w(px(260.))
                                        .gap_2()
                                        .p_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_semibold()
                                                .child(format!("Oxide {version_owned} available")),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(
                                                    "Download, verify, and install this update.",
                                                ),
                                        )
                                        .child(
                                            h_flex().justify_end().child(
                                                Button::new("titlebar-update-install")
                                                    .primary()
                                                    .small()
                                                    .loading(props.update_installing)
                                                    .disabled(props.update_installing)
                                                    .label(if props.update_installing {
                                                        "Installing…"
                                                    } else {
                                                        "Install update"
                                                    })
                                                    .on_click(move |_, window, cx| {
                                                        on_install(window, cx);
                                                    }),
                                            ),
                                        )
                                        .into_any_element()
                                }),
                        )
                    })
                    .child({
                        let on_settings = on_toggle_settings.clone();
                        Button::new("titlebar-open-settings")
                            .ghost()
                            .small()
                            .size(px(26.0))
                            .occlude()
                            .selected(props.settings_open)
                            .icon(Icon::new(LucideIcon::Settings).size(px(16.0)))
                            .tooltip(open_settings_tip)
                            .on_click(move |_, window, cx| {
                                on_settings(window, cx);
                            })
                    })
                    .child({
                        let on_dock = on_toggle_dock.clone();
                        Button::new("titlebar-toggle-dock")
                            .ghost()
                            .small()
                            .size(px(26.0))
                            .occlude()
                            .selected(props.dock_visible)
                            .icon(
                                Icon::new(if props.dock_visible {
                                    IconName::PanelRightClose
                                } else {
                                    IconName::PanelRightOpen
                                })
                                .size(px(16.0)),
                            )
                            .tooltip(toggle_dock_tip)
                            .on_click(move |_, window, cx| {
                                on_dock(window, cx);
                            })
                    }),
            ),
    )
}
