//! The tabs under the header of an issue or pull request detail.

use std::rc::Rc;

use gpui_kit::base::{Tab as BaseTab, Tabs};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, FocusHandle, FontWeight, InteractiveElement as _, IntoElement as _,
    KeyDownEvent, ParentElement as _, SharedString, Styled as _, TestSupportExt as _, Window, div,
    px,
};

use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxideTheme;

/// Below this width, in rems, the tabs drop their icons so none is clipped.
const ICONS_MIN_REMS: f32 = 23.0;

pub struct DetailTab {
    pub id: &'static str,
    pub icon_id: &'static str,
    pub icon: LucideIcon,
    pub label: &'static str,
    /// Element id and number of the badge after the label; zero shows none.
    pub count: Option<(&'static str, usize)>,
}

type OnSelect = Rc<dyn Fn(usize, &mut App)>;
type OnCompactChange = Rc<dyn Fn(bool, &mut App)>;

pub struct DetailTabsProps {
    pub id: &'static str,
    pub tabs: Vec<DetailTab>,
    pub selected: usize,
    /// The strip is too narrow for the icons, as measured on the last frame.
    pub compact: bool,
    /// Holds the keyboard focus of the strip, where Left and Right move between tabs.
    pub focus: FocusHandle,
    /// Takes the focus after a click on a tab.
    pub surface_focus: FocusHandle,
    pub on_select: OnSelect,
    pub on_compact_change: OnCompactChange,
}

pub fn render_detail_tabs(props: DetailTabsProps, window: &Window, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let DetailTabsProps {
        id,
        tabs,
        selected,
        compact,
        focus,
        surface_focus,
        on_select,
        on_compact_change,
    } = props;
    let focused = oxide_ui::widgets::is_keyboard_focus_visible(cx) && focus.is_focused(window);
    let len = tabs.len();
    let on_click = on_select.clone();

    let bar = Tabs::new(SharedString::from(format!("{id}-bar")))
        .tab_stop(false)
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .w_full()
        .flex_shrink_0()
        .px_3()
        .border_b_1()
        .border_color(palette.border)
        .children(tabs.into_iter().enumerate().map(|(ix, tab)| {
            let count = tab.count.filter(|&(_, count)| count > 0);
            let name: SharedString = match count {
                Some((_, count)) => format!("{} ({count})", tab.label).into(),
                None => tab.label.into(),
            };
            let is_selected = ix == selected;
            let on_click = on_click.clone();
            let surface_focus = surface_focus.clone();
            BaseTab::new(SharedString::from(format!("{id}-tab-{ix}")))
                .selected(is_selected)
                .set_position(ix + 1, len)
                .accessibility_label(name)
                .flex()
                .flex_row()
                .items_center()
                .px_2()
                .py_1p5()
                .text_xs()
                .font_weight(if is_selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if is_selected {
                    palette.text_bright
                } else {
                    palette.text_muted
                })
                .hover(|s| s.text_color(palette.text_bright))
                .border_b_2()
                .border_color(if is_selected {
                    cx.theme().primary
                } else {
                    cx.theme().transparent
                })
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    on_click(ix, cx);
                    surface_focus.focus(window, cx);
                })
                .child(
                    h_flex()
                        .id(tab.id)
                        .test_support()
                        .gap_1p5()
                        .items_center()
                        .when(!compact, |row| {
                            row.child(
                                div()
                                    .id(tab.icon_id)
                                    .test_support()
                                    .child(Icon::new(tab.icon).size_3p5()),
                            )
                        })
                        .child(tab.label)
                        .when_some(count, |row, (count_id, count)| {
                            row.child(
                                div()
                                    .id(count_id)
                                    .test_support()
                                    .h(px(16.0))
                                    .px(px(5.0))
                                    .rounded_full()
                                    .bg(palette.element)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_muted)
                                    .child(count.to_string()),
                            )
                        }),
                )
        }));

    div()
        .id(id)
        .test_support()
        .w_full()
        .flex_shrink_0()
        .track_focus(&focus)
        .tab_stop(true)
        .border_1()
        .border_color(if focused {
            palette.focus_ring
        } else {
            cx.theme().transparent
        })
        .rounded(cx.theme().radius)
        .on_key_down(move |ev: &KeyDownEvent, _, cx| {
            let mods = &ev.keystroke.modifiers;
            if mods.control || mods.platform || mods.alt || mods.shift {
                return;
            }
            let next = match ev.keystroke.key.as_str() {
                "left" => (selected + len - 1) % len,
                "right" => (selected + 1) % len,
                _ => return,
            };
            on_select(next, cx);
            cx.stop_propagation();
        })
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .on_children_prepainted(move |bounds, window, cx| {
                    let min = window.rem_size() * ICONS_MIN_REMS;
                    let narrow = bounds.first().is_some_and(|bar| bar.size.width < min);
                    let on_compact_change = on_compact_change.clone();
                    // A notify during prepaint schedules no frame, so apply it after the draw.
                    cx.defer(move |cx| on_compact_change(narrow, cx));
                })
                .child(bar),
        )
        .into_any_element()
}
