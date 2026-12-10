//! Shared context-menu item builders with hover and active click feedback.

use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, ElementId, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, rems,
};

use crate::assets::LucideIcon;
use crate::theme::OxideTheme;

#[derive(Clone)]
enum MenuIcon {
    Component(IconName),
    Lucide(LucideIcon),
}

fn build_context_menu_item(
    id: ElementId,
    label: SharedString,
    icon: Option<MenuIcon>,
    reserve_icon_space: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> PopupMenuItem {
    let a11y_label = label.clone();

    PopupMenuItem::element(move |_, cx| {
        let palette = OxideTheme::read(cx).palette;
        let radius = cx.theme().radius;
        let row_id = id.clone();
        let text = label.clone();
        let icon_opt = icon.clone();

        h_flex()
            .id(row_id)
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h(rems(1.625))
            .px(rems(0.5))
            .mx(rems(-0.5))
            .gap_x_1()
            .items_center()
            .rounded(radius)
            .cursor_pointer()
            .hover(move |s| s.bg(palette.element_hover).text_color(palette.text_bright))
            .active(move |s| s.bg(palette.element_active).text_color(palette.text_bright))
            .when_some(icon_opt, |row, menu_icon| match menu_icon {
                MenuIcon::Component(name) => row.child(Icon::new(name).xsmall()),
                MenuIcon::Lucide(name) => row.child(Icon::new(name).xsmall()),
            })
            .when(icon.is_none() && reserve_icon_space, |row| {
                row.child(Icon::empty().xsmall())
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text),
            )
    })
    .accessibility_label(a11y_label)
    .on_click(on_click)
}

/// The label of the "show in the file manager" action: "Reveal in Finder", "Reveal in File
/// Explorer" or "Reveal in File Manager", whichever the OS has.
pub fn reveal_label() -> SharedString {
    format!("Reveal in {}", oxide_platform::system::file_manager_name()).into()
}

/// What "Copy path" copies, from the Files view and from a Code tab alike: the entry's full path
/// in the OS's own form, built from the folder shown and the entry's `/`-separated path in it.
pub fn copied_path(folder: &str, relative: &str) -> String {
    let mut path = std::path::PathBuf::from(folder);
    for part in relative.split(['/', '\\']).filter(|part| !part.is_empty()) {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

/// Builds a [`PopupMenuItem`] with pointer cursor, hover highlight, and pressed
/// (`active`) visual feedback matching the rest of Oxide.
pub fn context_menu_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    reserve_icon_space: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> PopupMenuItem {
    build_context_menu_item(
        id.into(),
        label.into(),
        icon.map(MenuIcon::Component),
        reserve_icon_space,
        on_click,
    )
}

/// Builds a [`PopupMenuItem`] using an embedded [`LucideIcon`].
pub fn context_menu_item_lucide(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: LucideIcon,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> PopupMenuItem {
    build_context_menu_item(
        id.into(),
        label.into(),
        Some(MenuIcon::Lucide(icon)),
        true,
        on_click,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_path_gives_the_full_path_in_the_os_form() {
        if cfg!(windows) {
            assert_eq!(
                copied_path("C:\\work\\demo", "src/main.rs"),
                "C:\\work\\demo\\src\\main.rs"
            );
        } else {
            assert_eq!(
                copied_path("/work/demo", "src/main.rs"),
                "/work/demo/src/main.rs"
            );
            assert_eq!(
                copied_path("/work/demo/", "notes.md"),
                "/work/demo/notes.md"
            );
        }
    }
}
