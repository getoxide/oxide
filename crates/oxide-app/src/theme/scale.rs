//! The UI scale (ADR-0030): spacing, text sizes, corner radii, icon sizes and button heights
//! by role. Values are in rem, so they follow the UI font size; the pixel values in the docs
//! hold at the default UI font, where 1 rem is 16 px.
//!
//! `tools/checks/ui-scale.mjs` flags literal lengths off this scale; a token always passes.

use gpui_kit::component::Size;
use gpui_kit::{Pixels, Rems, px, rems};

/// Spacing between and around elements: padding, margins and gaps.
pub mod space {
    use super::{Rems, rems};

    /// 2 px: hairline gaps inside a compact control.
    pub const XXS: Rems = rems(0.125);
    /// 4 px: an icon and its label, items inside a row.
    pub const XS: Rems = rems(0.25);
    /// 8 px: siblings in a toolbar or a row.
    pub const SM: Rems = rems(0.5);
    /// 12 px: the inset of a pane or a bar.
    pub const MD: Rems = rems(0.75);
    /// 16 px: separate groups.
    pub const LG: Rems = rems(1.0);
    /// 24 px: separate sections.
    pub const XL: Rems = rems(1.5);
    /// 32 px: page margins on wide layouts.
    pub const XXL: Rems = rems(2.0);
}

/// Text sizes.
pub mod text {
    use super::{Rems, rems};

    /// 12 px: captions, secondary metadata.
    pub const XS: Rems = rems(0.75);
    /// 14 px: body text and controls.
    pub const SM: Rems = rems(0.875);
    /// 16 px: emphasised body, section titles in dense panes.
    pub const MD: Rems = rems(1.0);
    /// 18 px: the object's title (the page heading).
    pub const LG: Rems = rems(1.125);
    /// 20 px: the largest heading.
    pub const XL: Rems = rems(1.25);
}

/// Corner radii. Fully round (avatars, pills) uses `rounded_full()`.
pub mod radius {
    use super::{Rems, rems};

    /// 4 px: small marks such as badges and tags.
    pub const SM: Rems = rems(0.25);
    /// 6 px: controls and rows.
    pub const MD: Rems = rems(0.375);
    /// 8 px: cards, popovers and dialogs.
    pub const LG: Rems = rems(0.5);
}

/// Icon sizes.
pub mod icon {
    use super::{Rems, rems};

    /// 14 px: icons inside dense rows and 20 px buttons.
    pub const SM: Rems = rems(0.875);
    /// 16 px: icons inside toolbar buttons.
    pub const MD: Rems = rems(1.0);
}

/// Fixed window chrome.
pub mod chrome {
    use super::{Pixels, px};

    /// Height of the macOS titlebar, which leaves room for the traffic lights.
    pub const MAC_TITLEBAR_HEIGHT: Pixels = px(40.0);
    /// Height of the line both centre halves start with: the Terminal header and the Code tab
    /// row (ADR-0030, rule 7).
    pub const PANE_HEADER_HEIGHT: Pixels = px(36.0);
}

/// What a button is for, which decides its height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonRole {
    /// A titlebar or pane toolbar button: 24 px.
    Toolbar,
    /// A button in a dense Code workspace bar: 20 px.
    DenseToolbar,
    /// A command in a pane or a form, such as New terminal or Save: 32 px.
    Command,
}

impl ButtonRole {
    /// The `gpui-kit` size that gives the role its height.
    pub fn size(self) -> Size {
        match self {
            Self::Toolbar => Size::Small,
            Self::DenseToolbar => Size::XSmall,
            Self::Command => Size::Medium,
        }
    }

    /// The role's height.
    pub fn height(self) -> Rems {
        match self {
            Self::Toolbar => rems(1.5),
            Self::DenseToolbar => rems(1.25),
            Self::Command => rems(2.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT_REM: f32 = 16.0;

    fn pixels(values: &[Rems]) -> Vec<f32> {
        values.iter().map(|value| value.0 * DEFAULT_REM).collect()
    }

    #[test]
    fn the_scale_matches_adr_0030_at_the_default_ui_font() {
        assert_eq!(
            pixels(&[
                space::XXS,
                space::XS,
                space::SM,
                space::MD,
                space::LG,
                space::XL,
                space::XXL
            ]),
            [2.0, 4.0, 8.0, 12.0, 16.0, 24.0, 32.0]
        );
        assert_eq!(
            pixels(&[text::XS, text::SM, text::MD, text::LG, text::XL]),
            [12.0, 14.0, 16.0, 18.0, 20.0]
        );
        assert_eq!(
            pixels(&[radius::SM, radius::MD, radius::LG]),
            [4.0, 6.0, 8.0]
        );
        assert_eq!(pixels(&[icon::SM, icon::MD]), [14.0, 16.0]);
    }

    #[test]
    fn toolbar_buttons_are_24_px_and_dense_bars_20_px() {
        assert_eq!(
            pixels(&[
                ButtonRole::Toolbar.height(),
                ButtonRole::DenseToolbar.height(),
                ButtonRole::Command.height()
            ]),
            [24.0, 20.0, 32.0]
        );
    }
}
