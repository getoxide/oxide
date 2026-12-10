//! Platform-adapted window titlebar and chrome built on `gpui-kit`'s [`TitleBar`].

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, Size,
    StyledExt as _, TitleBar, h_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Entity, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

use crate::assets::LucideIcon;
use crate::shared::loading::ButtonLoadingExt as _;
use crate::shortcuts::{ShortcutActionId, ShortcutsGlobal};
use crate::theme::scale::{ButtonRole, chrome, icon, radius, space, text};

/// The widest an open error may get before it truncates (its tooltip shows all of it).
const ERROR_MAX_WIDTH: f32 = 320.0;

pub type TitlebarAction = Box<dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App) + 'static>;

/// Where the window is: the selected Terminal, its Project and its branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitlebarLocation {
    pub terminal: SharedString,
    pub project: Option<SharedString>,
    pub branch: Option<SharedString>,
}

/// The OS window title (Mission Control, the Window menu, the taskbar): what the titlebar shows,
/// or the app's name when no Terminal is open.
pub fn window_title(location: Option<&TitlebarLocation>) -> String {
    let Some(location) = location else {
        return "Oxide".to_string();
    };
    let mut parts = vec![location.terminal.as_ref()];
    parts.extend(location.project.as_deref());
    parts.extend(location.branch.as_deref());
    parts.join(" — ")
}

pub struct TitlebarProps<'a> {
    pub sidebar_visible: bool,
    pub location: Option<TitlebarLocation>,
    pub settings_open: bool,
    pub dock_visible: bool,
    pub error_text: Option<&'a str>,
    pub update_available_version: Option<&'a str>,
    /// What the install is doing, in the Updates section's words; `Some` while it downloads or installs.
    pub update_progress: Option<&'a str>,
    pub update_restart_ready: bool,
    /// The last install failed: the button says so and leads to the reason and Retry.
    pub update_failed: bool,
    pub update_tooltip: Option<&'a str>,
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
    let sidebar_label = if props.sidebar_visible {
        "Hide sidebar"
    } else {
        "Show sidebar"
    };
    let sidebar_tip = shortcuts.title_with_shortcut(sidebar_label, ShortcutActionId::ToggleSidebar);
    let open_settings_tip =
        shortcuts.title_with_shortcut("Settings", ShortcutActionId::OpenSettings);
    let toggle_dock_tip =
        shortcuts.title_with_shortcut("Issues and pull requests", ShortcutActionId::ToggleTools);

    let on_toggle_sidebar = Rc::new(props.on_toggle_sidebar);
    let on_toggle_settings = Rc::new(props.on_toggle_settings);
    let on_toggle_dock = Rc::new(props.on_toggle_dock);
    let on_click_update = Rc::new(props.on_click_update);
    let on_dismiss_error = Rc::new(props.on_dismiss_error);
    let on_close_window = Rc::new(props.on_close_window);

    let mut bar = TitleBar::new()
        .when(cfg!(target_os = "macos"), |b| {
            b.h(chrome::MAC_TITLEBAR_HEIGHT)
        })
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
            .when(cfg!(target_os = "macos"), |row| row.pr(space::SM))
            .justify_between()
            .items_center()
            .gap(space::SM)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap(space::SM)
                    .child({
                        // One control hides and shows the sidebar; its icon says which it will do.
                        let on_toggle = on_toggle_sidebar.clone();
                        Button::new("titlebar-toggle-sidebar")
                            .ghost()
                            .with_size(ButtonRole::Toolbar.size())
                            .occlude()
                            .icon(
                                Icon::new(if props.sidebar_visible {
                                    IconName::PanelLeftClose
                                } else {
                                    IconName::PanelLeftOpen
                                })
                                .size(icon::MD),
                            )
                            .accessibility_label(sidebar_label)
                            .tooltip(sidebar_tip)
                            .on_click(move |_, window, cx| {
                                on_toggle(window, cx);
                            })
                    })
                    .when_some(props.location, |row, location| {
                        row.child(render_location(location, cx))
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
                    .gap(space::XS)
                    .when_some(props.error_text, |row, err| {
                        let on_dismiss = on_dismiss_error.clone();
                        let err_str = err.to_string();
                        row.child(
                            h_flex()
                                .id("titlebar-error")
                                .occlude()
                                .items_center()
                                .gap(space::XS)
                                .px(space::SM)
                                .py(space::XXS)
                                .rounded(radius::MD)
                                .bg(cx.theme().danger.opacity(0.12))
                                .child(
                                    div()
                                        .id("titlebar-error-text")
                                        .text_size(text::XS)
                                        .text_color(cx.theme().danger)
                                        .max_w(px(ERROR_MAX_WIDTH))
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
                                    // Inside the error, so the error stays as tall as a toolbar button.
                                    Button::new("titlebar-error-dismiss")
                                        .ghost()
                                        .with_size(ButtonRole::DenseToolbar.size())
                                        .icon(IconName::Close)
                                        .on_click(move |_, window, cx| {
                                            on_dismiss(window, cx);
                                        }),
                                ),
                        )
                    })
                    .when_some(props.update_available_version, |row, version| {
                        let on_update = on_click_update.clone();
                        let busy = props.update_progress.is_some();
                        let label = if let Some(progress) = props.update_progress {
                            progress.to_string()
                        } else if props.update_restart_ready {
                            "Restart to update".to_string()
                        } else if props.update_failed {
                            "Update failed".to_string()
                        } else {
                            format!("Update {version}")
                        };
                        let failed = props.update_failed && !busy;
                        let danger = cx.theme().danger;
                        let tooltip = props
                            .update_tooltip
                            .unwrap_or("Download, verify, and install this update");
                        row.child(
                            // Routine news: outlined, not the filled primary (ADR-0030, rule 5).
                            Button::new("titlebar-update")
                                .outline()
                                .with_size(ButtonRole::Toolbar.size())
                                .occlude()
                                .disabled(busy)
                                .material_loading(
                                    "titlebar-update-spinner",
                                    busy,
                                    None,
                                    label,
                                    Size::XSmall,
                                )
                                .when(failed, |button| {
                                    button.icon(
                                        Icon::new(LucideIcon::TriangleAlert)
                                            .size(icon::SM)
                                            .text_color(danger),
                                    )
                                })
                                .tooltip(tooltip)
                                .on_click(move |_, window, cx| {
                                    on_update(window, cx);
                                }),
                        )
                    })
                    .child({
                        let on_settings = on_toggle_settings.clone();
                        Button::new("titlebar-open-settings")
                            .ghost()
                            .with_size(ButtonRole::Toolbar.size())
                            .occlude()
                            .selected(props.settings_open)
                            .icon(Icon::new(LucideIcon::Settings).size(icon::MD))
                            .accessibility_label("Settings")
                            .tooltip(open_settings_tip)
                            .on_click(move |_, window, cx| {
                                on_settings(window, cx);
                            })
                    })
                    .child({
                        let on_dock = on_toggle_dock.clone();
                        Button::new("titlebar-toggle-dock")
                            .ghost()
                            .with_size(ButtonRole::Toolbar.size())
                            .occlude()
                            .selected(props.dock_visible)
                            .icon(
                                Icon::new(if props.dock_visible {
                                    IconName::PanelRightClose
                                } else {
                                    IconName::PanelRightOpen
                                })
                                .size(icon::MD),
                            )
                            .accessibility_label("Issues and pull requests")
                            .tooltip(toggle_dock_tip)
                            .on_click(move |_, window, cx| {
                                on_dock(window, cx);
                            })
                    }),
            ),
    )
}

/// The selected Terminal's name, then its Project and branch, quieter. Plain text: dragging
/// over it still moves the window.
fn render_location(location: TitlebarLocation, cx: &gpui_kit::App) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .min_w_0()
        .items_center()
        .gap(space::SM)
        .text_size(text::SM)
        .child(
            div()
                .id("titlebar-terminal")
                .test_support()
                .aria_label(location.terminal.clone())
                .min_w_0()
                .truncate()
                .font_semibold()
                .text_color(cx.theme().foreground)
                .child(location.terminal),
        )
        .when_some(location.project, |row, project| {
            row.child(
                div()
                    .id("titlebar-project")
                    .test_support()
                    .aria_label(project.clone())
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(project),
            )
        })
        .when_some(location.branch, |row, branch| {
            row.child(
                h_flex()
                    .id("titlebar-branch")
                    .test_support()
                    .aria_label(branch.clone())
                    .min_w_0()
                    .items_center()
                    .gap(space::XS)
                    .text_size(text::XS)
                    .text_color(muted)
                    .child(Icon::new(LucideIcon::GitBranch).size(icon::SM))
                    .child(div().min_w_0().truncate().child(branch)),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(project: Option<&str>, branch: Option<&str>) -> TitlebarLocation {
        TitlebarLocation {
            terminal: "Deploy".into(),
            project: project.map(|p| p.to_string().into()),
            branch: branch.map(|b| b.to_string().into()),
        }
    }

    #[test]
    fn the_window_title_reads_terminal_project_and_branch() {
        assert_eq!(
            window_title(Some(&location(Some("acme-web"), Some("main")))),
            "Deploy — acme-web — main"
        );
        assert_eq!(
            window_title(Some(&location(None, Some("main")))),
            "Deploy — main"
        );
        assert_eq!(window_title(Some(&location(None, None))), "Deploy");
        assert_eq!(window_title(None), "Oxide");
    }
}
