//! Platform-adapted window titlebar and chrome built on `gpui-kit`'s [`TitleBar`].

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, Size,
    StyledExt as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, Entity, Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div, px, relative,
};

use oxide_terminal_ui::session_view::{SshUploadStatusSnapshot, format_ssh_upload_bytes};
use oxide_ui::assets::LucideIcon;
use oxide_ui::shortcuts::{ShortcutActionId, ShortcutsGlobal};
use oxide_ui::theme::{OxideTheme, TITLEBAR_HEIGHT};
use oxide_ui::widgets::loading::ButtonLoadingExt as _;

/// Trailing inset of the macOS titlebar buttons, matching the traffic lights' leading margin.
const TRAILING_INSET: f32 = 10.0;

pub type TitlebarAction = Box<dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App) + 'static>;
pub type TitlebarBoolAction =
    Box<dyn Fn(bool, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static>;
pub type TitlebarIdAction = Box<dyn Fn(u32, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static>;

pub struct TitlebarProps<'a> {
    pub sidebar_visible: bool,
    pub settings_open: bool,
    pub dock_visible: bool,
    pub ssh_uploads: Vec<SshUploadStatusSnapshot>,
    pub ssh_upload_popover_open: bool,
    pub error_text: Option<&'a str>,
    pub update_available_version: Option<&'a str>,
    pub update_installing: bool,
    /// The update is installed and its restart was cancelled: the button restarts Oxide.
    pub update_restart_ready: bool,
    /// The restart into the update is under way, so there is nothing to press.
    pub update_restarting: bool,
    pub update_tooltip: Option<&'a str>,
    pub menu_bar: Option<Entity<AppMenuBar>>,
    pub on_toggle_sidebar: TitlebarAction,
    pub on_toggle_settings: TitlebarAction,
    pub on_toggle_dock: TitlebarAction,
    pub on_toggle_ssh_upload_popover: TitlebarBoolAction,
    pub on_cancel_ssh_upload: TitlebarIdAction,
    pub on_click_update: TitlebarAction,
    pub on_dismiss_error: TitlebarAction,
    pub on_close_window: TitlebarAction,
}

/// Renders the native-feeling custom titlebar across macOS, Linux, and Windows.
pub fn render_titlebar(props: TitlebarProps<'_>, cx: &gpui_kit::App) -> impl IntoElement {
    let shortcuts = cx.global::<ShortcutsGlobal>();
    let toggle_sidebar_tip = shortcuts.title_with_shortcut(
        if props.sidebar_visible {
            "Hide sidebar"
        } else {
            "Show sidebar"
        },
        ShortcutActionId::ToggleSidebar,
    );
    let open_settings_tip =
        shortcuts.title_with_shortcut("Settings", ShortcutActionId::OpenSettings);
    let toggle_dock_tip =
        shortcuts.title_with_shortcut("Issues and Pull requests", ShortcutActionId::ToggleTools);

    let on_toggle_sidebar = Rc::new(props.on_toggle_sidebar);
    let on_toggle_settings = Rc::new(props.on_toggle_settings);
    let on_toggle_dock = Rc::new(props.on_toggle_dock);
    let on_toggle_ssh_upload_popover = Rc::new(props.on_toggle_ssh_upload_popover);
    let on_cancel_ssh_upload = Rc::new(props.on_cancel_ssh_upload);
    let on_click_update = Rc::new(props.on_click_update);
    let on_dismiss_error = Rc::new(props.on_dismiss_error);
    let on_close_window = Rc::new(props.on_close_window);
    let ssh_uploads = props.ssh_uploads;
    let ssh_upload_popover_open = props.ssh_upload_popover_open;

    let mut bar = TitleBar::new()
        .h(TITLEBAR_HEIGHT)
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
                    .when(!props.settings_open, |row| {
                        let on_toggle = on_toggle_sidebar.clone();
                        row.child(
                            Button::new("titlebar-toggle-sidebar")
                                .ghost()
                                .small()
                                .size(px(26.0))
                                .occlude()
                                .selected(props.sidebar_visible)
                                .icon(
                                    Icon::new(if props.sidebar_visible {
                                        IconName::PanelLeftClose
                                    } else {
                                        IconName::PanelLeftOpen
                                    })
                                    .size(px(16.0)),
                                )
                                .tooltip(toggle_sidebar_tip)
                                .on_click(move |_, window, cx| {
                                    on_toggle(window, cx);
                                }),
                        )
                    })
                    .when(!cfg!(target_os = "macos"), |row| {
                        row.when_some(props.menu_bar.clone(), |r, menu| {
                            r.child(div().min_w_0().h_full().child(menu))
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
                        let busy = props.update_installing || props.update_restarting;
                        let label = if props.update_restarting {
                            "Restarting…".to_string()
                        } else if props.update_installing {
                            "Installing…".to_string()
                        } else if props.update_restart_ready {
                            "Restart to update".to_string()
                        } else {
                            format!("Update {version}")
                        };
                        let tooltip = props
                            .update_tooltip
                            .unwrap_or("Download, verify, and install this update");
                        row.child(
                            Button::new("titlebar-update")
                                .primary()
                                .xsmall()
                                .occlude()
                                .disabled(busy)
                                .material_loading(
                                    "titlebar-update-spinner",
                                    busy,
                                    None,
                                    label,
                                    Size::XSmall,
                                )
                                .tooltip(tooltip)
                                .on_click(move |_, window, cx| {
                                    on_update(window, cx);
                                }),
                        )
                    })
                    .when(!ssh_uploads.is_empty(), |row| {
                        let on_toggle = on_toggle_ssh_upload_popover.clone();
                        let on_cancel = on_cancel_ssh_upload.clone();
                        let uploads = ssh_uploads.clone();
                        let palette = OxideTheme::read(cx).palette;
                        let trigger_tip = if uploads.len() == 1 {
                            format!("Uploading {}", uploads[0].file_name)
                        } else {
                            format!("Uploading {} files", uploads.len())
                        };
                        row.child(
                            div().occlude().child(
                                Popover::new("titlebar-ssh-upload-popover")
                                    .anchor(Anchor::TopRight)
                                    .open(ssh_upload_popover_open)
                                    .on_open_change(move |open, window, cx| {
                                        on_toggle(*open, window, cx);
                                    })
                                    .w(px(320.0))
                                    .p(px(10.0))
                                    .trigger(
                                        Button::new("titlebar-ssh-upload")
                                            .ghost()
                                            .small()
                                            .size(px(26.0))
                                            .selected(ssh_upload_popover_open)
                                            .icon(
                                                Icon::new(LucideIcon::Upload)
                                                    .size(px(16.0))
                                                    .text_color(palette.text_accent),
                                            )
                                            .tooltip(trigger_tip),
                                    )
                                    .content(move |state, _, cx| {
                                        let palette = OxideTheme::read(cx).palette;
                                        let content_focus = state.focus_handle(cx);
                                        oxide_ui::widgets::wire_vertical_arrow_focus_nav(
                                            v_flex()
                                                .w_full()
                                                .gap(px(10.0))
                                                .track_focus(&content_focus),
                                        )
                                        .children(
                                            uploads.iter().map(|upload| {
                                                let on_cancel_row = on_cancel.clone();
                                                let tab_id = upload.tab_id;
                                                let pct = upload
                                                    .bytes_sent
                                                    .saturating_mul(100)
                                                    .checked_div(upload.total_bytes)
                                                    .unwrap_or(0)
                                                    .min(100);
                                                let fraction = if upload.total_bytes > 0 {
                                                    (upload.bytes_sent as f32
                                                        / upload.total_bytes as f32)
                                                        .clamp(0.0, 1.0)
                                                } else {
                                                    0.0
                                                };
                                                let title = if upload.file_count > 1 {
                                                    format!(
                                                        "{} ({} of {})",
                                                        upload.file_name,
                                                        upload.file_index,
                                                        upload.file_count
                                                    )
                                                } else {
                                                    upload.file_name.clone()
                                                };
                                                let stats = if upload.total_bytes > 0 {
                                                    format!(
                                                        "{} / {} ({pct}%)",
                                                        format_ssh_upload_bytes(upload.bytes_sent),
                                                        format_ssh_upload_bytes(upload.total_bytes)
                                                    )
                                                } else {
                                                    "Preparing…".to_string()
                                                };
                                                v_flex()
                                                    .w_full()
                                                    .gap(px(6.0))
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .gap(px(8.0))
                                                            .items_center()
                                                            .child(
                                                                Icon::new(LucideIcon::Upload)
                                                                    .size(px(13.0))
                                                                    .text_color(
                                                                        palette.text_accent,
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .text_xs()
                                                                    .font_medium()
                                                                    .text_color(palette.text_bright)
                                                                    .truncate()
                                                                    .child(title),
                                                            )
                                                            .child({
                                                                let on_cancel_key =
                                                                    on_cancel_row.clone();
                                                                Button::new((
                                                                    "titlebar-ssh-upload-cancel",
                                                                    tab_id,
                                                                ))
                                                                .outline()
                                                                .xsmall()
                                                                .h(px(20.0))
                                                                .px(px(7.0))
                                                                .label("Cancel")
                                                                .on_key_down(
                                                                    move |ev: &KeyDownEvent,
                                                                          window,
                                                                          cx| {
                                                                        let m =
                                                                            &ev.keystroke.modifiers;
                                                                        let plain = !m.control
                                                                            && !m.platform
                                                                            && !m.alt
                                                                            && !m.shift;
                                                                        if plain
                                                                            && matches!(
                                                                                ev.keystroke
                                                                                    .key
                                                                                    .as_str(),
                                                                                "enter" | "space"
                                                                            )
                                                                        {
                                                                            on_cancel_key(
                                                                                tab_id, window, cx,
                                                                            );
                                                                            cx.stop_propagation();
                                                                        }
                                                                    },
                                                                )
                                                                .on_click(move |_, window, cx| {
                                                                    on_cancel_row(
                                                                        tab_id, window, cx,
                                                                    );
                                                                })
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .h(px(4.0))
                                                            .rounded_full()
                                                            .bg(palette.border)
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .h_full()
                                                                    .w(relative(fraction))
                                                                    .rounded_full()
                                                                    .bg(palette.text_accent),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(palette.text_muted)
                                                            .child(stats),
                                                    )
                                            }),
                                        )
                                    }),
                            ),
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
