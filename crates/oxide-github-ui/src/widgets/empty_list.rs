//! What the Issues and Pull request lists show when they have no rows.

use gpui_kit::component::{StyledExt as _, v_flex};
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    TestSupportExt as _, div, px,
};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::mascot::{MascotMood, render_mascot};

/// Centres the mascot over a title and a line of text: asleep when there is no work, awake when the
/// filters hide it. The toolbar above has the button that creates one.
pub(crate) fn render_empty_list(
    id: &'static str,
    mood: MascotMood,
    title: &'static str,
    body: &'static str,
    cx: &App,
) -> impl IntoElement {
    let palette = OxideTheme::read(cx).palette;
    v_flex()
        .id(id)
        .test_support()
        .w_full()
        .flex_1()
        .flex_shrink_0()
        .px_4()
        // Above the middle, where the eye looks for it.
        .pb_16()
        .items_center()
        .justify_center()
        .child(render_mascot(mood, cx))
        .child(
            div()
                .mt_4()
                .text_base()
                .font_semibold()
                .text_color(palette.text_bright)
                .child(title),
        )
        .child(
            div()
                .mt_1()
                .max_w(px(300.0))
                .text_sm()
                .text_center()
                .text_color(palette.text_muted)
                .child(body),
        )
}
