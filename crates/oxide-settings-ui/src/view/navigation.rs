//! The left column of Settings: the way back, the search field, the pages and, while the sidebar it
//! sits in is hidden, the Footer.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, ThemeStyled as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, Role, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px, relative, rems,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::preferences::footer_shown;
use oxide_ui::theme::{FontRole, OxideTheme, ui_rem_size};

use super::SettingsView;
use crate::catalogue::SettingsPage;
use crate::components::focus_shows;

const MIN_WIDTH: f32 = 232.0;
const MAX_WIDTH: f32 = 300.0;
/// Its width in rems between the two, so larger text gets a wider column.
const WIDTH: f32 = 15.0;
/// One rem at the default interface font size, in pixels.
const DEFAULT_REM: f32 = 16.0;

fn interface_rem(cx: &App) -> Pixels {
    let theme = OxideTheme::read(cx);
    ui_rem_size(theme.appearance.font_style(FontRole::Ui).size)
}

fn navigation_width(cx: &App) -> Pixels {
    (interface_rem(cx) * WIDTH).clamp(px(MIN_WIDTH), px(MAX_WIDTH))
}

/// How wide the navigation is for text of the default size: the same column holds less of larger
/// text. The Footer under it picks its labels by this.
pub fn navigation_text_width(cx: &App) -> f32 {
    navigation_width(cx) / interface_rem(cx) * DEFAULT_REM
}

/// Where `page` comes among the entries and the names of their groups.
pub(super) fn entry_index(page: SettingsPage) -> usize {
    let mut section = None;
    let mut index = page as usize;
    for before in &SettingsPage::ALL[..=page as usize] {
        if before.section() != section {
            section = before.section();
            index += 1;
        }
    }
    index
}

impl SettingsView {
    pub(super) fn render_navigation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let searching = !self.query(cx).is_empty();
        let footer = self.footer.clone().filter(|_| footer_shown(cx));
        let mut pages = v_flex()
            .id("settings-pages")
            .test_support()
            .role(Role::TabList)
            .aria_label("Settings pages")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.navigation_scroll)
            .px(rems(0.75))
            .pt(rems(0.125))
            .pb(rems(0.625));
        let mut section = None;
        for page in SettingsPage::ALL {
            if page.section() != section {
                section = page.section();
                pages = pages.children(section.map(|name| {
                    div()
                        .flex_none()
                        .px(rems(0.625))
                        .pt(rems(1.0))
                        .pb(rems(0.25))
                        .text_size(rems(0.75))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text_muted)
                        .child(name)
                }));
            }
            // Room for the focus ring, also when the page is scrolled to an edge.
            pages = pages.child(
                div()
                    .flex_none()
                    .w_full()
                    .py(rems(0.125))
                    .child(self.render_page_entry(page, searching, window, cx)),
            );
        }

        v_flex()
            .id("settings-navigation")
            .test_support()
            .w(navigation_width(cx))
            .flex_none()
            .h_full()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(p.border)
            .child(
                v_flex()
                    .flex_none()
                    .w_full()
                    .px(rems(0.75))
                    .pt(rems(0.75))
                    .pb(rems(0.5))
                    .gap(rems(0.75))
                    .child(
                        h_flex().w_full().child(
                            Button::new("settings-back")
                                .outline()
                                .w_full()
                                .justify_start()
                                .icon(Icon::new(LucideIcon::ArrowLeft))
                                .label("Back to Oxide")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    (this.on_close)(window, cx);
                                })),
                        ),
                    )
                    .child(
                        div().id("settings-search").test_support().w_full().child(
                            Input::new(&self.search)
                                .small()
                                .cleanable(true)
                                .aria_label("Search settings")
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .xsmall()
                                        .text_color(p.text_muted),
                                ),
                        ),
                    ),
            )
            .child(pages)
            .children(footer.map(|footer| div().flex_none().w_full().child(footer)))
            .into_any_element()
    }

    fn render_page_entry(
        &self,
        page: SettingsPage,
        searching: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let current = page == self.page;
        // Search results come from every page, so none is marked while they show.
        let selected = current && !searching;
        let focus = &self.page_focus[page as usize];
        h_flex()
            .id(page.test_id())
            .test_support()
            .role(Role::Tab)
            .aria_label(page.label())
            .aria_selected(selected)
            .track_focus(&focus.clone().tab_stop(current))
            .flex_none()
            .w_full()
            .min_h(rems(2.0))
            .px(rems(0.625))
            .py(rems(0.25))
            .gap(rems(0.5))
            .items_center()
            .rounded(rems(0.375))
            .text_size(rems(0.8125))
            .line_height(relative(1.4))
            .font_weight(if selected {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(if selected {
                p.text_bright
            } else {
                p.text_muted
            })
            .cursor_pointer()
            .when(selected, |entry| entry.bg(p.element))
            .when(!selected, |entry| {
                entry.hover(move |style| style.bg(p.element_hover).text_color(p.text))
            })
            .active(move |style| style.bg(p.element_active).text_color(p.text_bright))
            .when(focus_shows(focus, window), |entry| {
                entry.focus_ring_style(window, cx)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show_page(page, window, cx);
                this.focus(window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let last = SettingsPage::ALL.len() - 1;
                let index = page as usize;
                let next = match event.keystroke.key.as_str() {
                    "up" => index.saturating_sub(1),
                    "down" => (index + 1).min(last),
                    "home" => 0,
                    "end" => last,
                    "right" | "enter" | "space" => {
                        this.focus_content(window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => return,
                };
                if next != index {
                    this.show_page(SettingsPage::ALL[next], window, cx);
                    this.focus(window, cx);
                }
                cx.stop_propagation();
            }))
            .child(Icon::new(page.icon()).size(rems(1.0)).flex_shrink_0())
            .child(div().flex_1().min_w_0().truncate().child(page.label()))
            .into_any_element()
    }
}
