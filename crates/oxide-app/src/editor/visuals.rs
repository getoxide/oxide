//! Bracket pair colorization.

use gpui_kit::Hsla;

use oxide_ui::theme::OxidePalette;

/// Returns the Titanium palette colors used to cycle nested bracket pairs by depth.
pub fn bracket_pair_colors(palette: &OxidePalette) -> [Hsla; 4] {
    [
        palette.warning,
        palette.hint,
        palette.text_accent,
        palette.success,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracket_pair_colors_differ_between_dark_and_light_palettes() {
        let dark = bracket_pair_colors(&OxidePalette::dark());
        let light = bracket_pair_colors(&OxidePalette::light());
        assert_ne!(dark, light);
    }
}
