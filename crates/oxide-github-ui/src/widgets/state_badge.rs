//! The state badge of an issue or pull request, in list cards and detail headers.

use gpui_kit::component::{Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, FontWeight, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, Styled as _, TestSupportExt as _, px,
};

use oxide_ui::assets::LucideIcon;

/// Height of the first and last row of a list card and detail header, the same for issues and
/// pull requests so their cards are the same size.
pub const CARD_ROW_HEIGHT: f32 = 22.0;

/// Squared like the CI, conflicts and review glyphs of the pull request list.
pub fn render_state_badge(
    id: SharedString,
    icon: Icon,
    label: SharedString,
    background: Hsla,
    foreground: Hsla,
    menu: bool,
) -> AnyElement {
    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(px(CARD_ROW_HEIGHT))
        .px_2()
        .gap_1()
        .items_center()
        .rounded_md()
        .bg(background)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(foreground)
        .child(icon.size(px(13.0)))
        .child(label)
        .when(menu, |badge| {
            badge.child(Icon::new(LucideIcon::ChevronDown).size(px(12.0)))
        })
        .into_any_element()
}
