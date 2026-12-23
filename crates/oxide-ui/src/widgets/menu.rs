//! Shared context-menu item builders with hover and active click feedback.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, Context, DismissEvent, ElementId, InteractiveElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    WeakEntity, Window, div, rems,
};

use crate::assets::LucideIcon;
use crate::theme::OxideTheme;

/// The row a context menu is open for, held by the view that draws the rows.
///
/// An open menu takes the pointer and the focus, so the row loses its hover and focus styles. The
/// view asks [`Self::is_open_for`] to keep that row marked until the menu closes.
pub struct OpenMenuRow<K>(Option<(K, [Subscription; 3])>);

impl<K> Default for OpenMenuRow<K> {
    fn default() -> Self {
        Self(None)
    }
}

impl<K: PartialEq + 'static> OpenMenuRow<K> {
    /// Whether the open menu belongs to the row `key`.
    pub fn is_open_for(&self, key: &K) -> bool {
        self.0.as_ref().is_some_and(|(open, _)| open == key)
    }

    /// Marks the row `key` of `view` while the menu being built is open. Call it from the row's
    /// `context_menu` builder; `field` finds this state in the view.
    pub fn mark<V: 'static>(
        view: &WeakEntity<V>,
        key: K,
        field: fn(&mut V) -> &mut Self,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) {
        let menu = cx.entity();
        let _updated = view.update(cx, |view, cx| {
            let dismissed = cx.subscribe(&menu, move |view, _, _: &DismissEvent, cx| {
                field(view).0 = None;
                cx.notify();
            });
            // A menu dropped with its row, as when the tree changes folder, is never dismissed.
            let dropped = cx.observe_release(&menu, move |view, _, cx| {
                field(view).0 = None;
                cx.notify();
            });
            // Nor is a menu whose row moves from under it: it is no longer drawn, so the focus it
            // held is lost. The shell may have moved the focus on already.
            let hidden = cx.on_focus_lost(window, {
                let menu = menu.downgrade();
                move |_, _, cx| {
                    let _closed = menu.update(cx, |_, cx| cx.emit(DismissEvent));
                }
            });
            field(view).0 = Some((key, [dismissed, dropped, hidden]));
            cx.notify();
        });
    }
}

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
    use gpui_kit::component::menu::ContextMenuExt as _;
    use gpui_kit::{
        Entity, IntoElement, MouseButton, Render, TestAppContext, VisualTestContext, point, px,
    };

    use super::*;

    struct Rows {
        shown: bool,
        /// The space above the row.
        above: f32,
        menu_row: OpenMenuRow<u32>,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.weak_entity();
            div().size_full().pt(px(self.above)).when(self.shown, |el| {
                el.child(div().id("row").w_full().h(px(40.)).context_menu(
                    move |menu, window, cx| {
                        OpenMenuRow::mark(
                            &view,
                            1,
                            |rows: &mut Rows| &mut rows.menu_row,
                            window,
                            cx,
                        );
                        menu.item(context_menu_item("item", "Item", None, false, |_, _, _| {}))
                    },
                ))
            })
        }
    }

    fn draw(window: &mut VisualTestContext) {
        window.update(|window, cx| window.draw(cx).clear(cx));
        window.run_until_parked();
    }

    fn is_marked(rows: &Entity<Rows>, window: &VisualTestContext) -> bool {
        rows.read_with(window, |rows, _| rows.menu_row.is_open_for(&1))
    }

    /// Opens the row's menu, changes the rows, with the window in the background when `inactive`,
    /// and tells whether the row is still marked.
    fn marked_after(change: fn(&mut Rows), inactive: bool, cx: &mut TestAppContext) -> bool {
        cx.update(gpui_kit::init);
        cx.update(|cx| crate::theme::apply_theme(crate::theme::Appearance::default(), cx));
        let (rows, window) = cx.add_window_view(|_, _| Rows {
            shown: true,
            above: 0.,
            menu_row: OpenMenuRow::default(),
        });
        window.update(|window, _| window.activate_window());
        draw(window);
        window.simulate_mouse_down(
            point(px(10.), px(10.)),
            MouseButton::Right,
            Default::default(),
        );
        draw(window);
        assert!(is_marked(&rows, window));

        if inactive {
            window.deactivate_window();
            draw(window);
        }
        rows.update(window, |rows, cx| {
            change(rows);
            cx.notify();
        });
        draw(window);
        draw(window);
        is_marked(&rows, window)
    }

    #[gpui_kit::test]
    fn a_row_drawn_again_in_place_stays_marked(cx: &mut TestAppContext) {
        assert!(marked_after(|_| {}, false, cx));
    }

    #[gpui_kit::test]
    fn a_row_stays_marked_while_the_window_is_inactive(cx: &mut TestAppContext) {
        assert!(marked_after(|_| {}, true, cx));
    }

    #[gpui_kit::test]
    fn a_row_that_goes_away_with_its_menu_open_is_no_longer_marked(cx: &mut TestAppContext) {
        assert!(!marked_after(|rows| rows.shown = false, false, cx));
    }

    #[gpui_kit::test]
    fn a_row_that_moves_from_under_its_menu_is_no_longer_marked(cx: &mut TestAppContext) {
        assert!(!marked_after(|rows| rows.above = 100., false, cx));
    }

    #[gpui_kit::test]
    fn a_row_that_moves_while_the_window_is_inactive_is_no_longer_marked(cx: &mut TestAppContext) {
        assert!(!marked_after(|rows| rows.above = 100., true, cx));
    }
}
