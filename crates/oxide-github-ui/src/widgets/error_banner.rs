//! Shared inline error banner for GitHub Surfaces (Issues and Pull requests).

use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, div, px,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxidePalette;

/// Renders a compact, bounded error callout so a failed `gh` call never floods the surface with
/// raw red text.
pub(crate) fn render_error_banner(message: String, palette: &OxidePalette) -> impl IntoElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.tint(palette.error, 0.28))
        .bg(palette.tint(palette.error, 0.10))
        .child(
            div().flex_shrink_0().mt(px(1.0)).child(
                Icon::new(LucideIcon::CircleAlert)
                    .with_size(px(14.0))
                    .text_color(palette.error),
            ),
        )
        .child(
            div()
                .id("error-banner-text")
                .flex_1()
                .min_w_0()
                .max_h(px(96.0))
                .overflow_y_scroll()
                .text_xs()
                .line_height(px(17.0))
                .text_color(palette.text)
                .child(message),
        )
}
