//! Contrast computed from the theme tokens (spec #770, ticket #792): in both themes text reaches
//! 4.5:1 against the surfaces it sits on, and icons, status marks and the focus ring reach 3:1.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support: a failed unwrap is a test failure"
)]

use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{Hsla, TestAppContext};
use oxide_app_lib::init_app;
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::theme::contrast::{MIN_MARK, MIN_TEXT, contrast_ratio};
use oxide_app_lib::theme::{
    Appearance, OxidePalette, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, apply_theme,
};
use oxide_core::Core;

fn palettes() -> [(&'static str, OxidePalette); 2] {
    [
        ("dark", OxidePalette::dark()),
        ("light", OxidePalette::light()),
    ]
}

/// Every pair under `min`, as `theme: name on surface = ratio`.
fn below(
    theme: &str,
    min: f32,
    foregrounds: &[(&str, Hsla)],
    backgrounds: &[(&str, Hsla)],
) -> Vec<String> {
    let mut failing = Vec::new();
    for (name, fg) in foregrounds {
        for (surface, bg) in backgrounds {
            let ratio = contrast_ratio(*fg, *bg);
            if ratio < min {
                failing.push(format!("{theme}: {name} on {surface} = {ratio:.2}"));
            }
        }
    }
    failing
}

fn surfaces(p: &OxidePalette) -> [(&'static str, Hsla); 3] {
    [
        ("background", p.background),
        ("surface", p.surface),
        ("elevated", p.elevated),
    ]
}

#[test]
fn text_reaches_4_5_to_1_on_every_surface_in_both_themes() {
    let mut failing = Vec::new();
    for (theme, p) in palettes() {
        let text = [
            ("text", p.text),
            ("text_bright", p.text_bright),
            ("text_muted", p.text_muted),
            ("text_disabled", p.text_disabled),
            ("text_accent", p.text_accent),
            ("error", p.error),
            ("success", p.success),
            ("warning", p.warning),
            ("hint", p.hint),
        ];
        failing.extend(below(theme, MIN_TEXT, &text, &surfaces(&p)));
        // Counts and chips sit on the element fill.
        failing.extend(below(
            theme,
            MIN_TEXT,
            &[("text", p.text), ("text_muted", p.text_muted)],
            &[("element", p.element)],
        ));
        // Text on the filled buttons.
        failing.extend(below(
            theme,
            MIN_TEXT,
            &[("accent_foreground", p.accent_foreground)],
            &[("accent", p.accent), ("accent_hover", p.accent_hover)],
        ));
        failing.extend(below(
            theme,
            MIN_TEXT,
            &[("on_danger", p.on_danger)],
            &[("danger", p.danger), ("danger_hover", p.danger_hover)],
        ));
        // The editor: code, comments and line numbers.
        let code = [
            ("editor_fg", p.editor_fg),
            ("syntax_comment", p.syntax_comment),
            ("syntax_keyword", p.syntax_keyword),
            ("syntax_string", p.syntax_string),
            ("syntax_number", p.syntax_number),
            ("syntax_type", p.syntax_type),
            ("syntax_operator", p.syntax_operator),
            ("editor_line_number", p.editor_line_number),
            ("editor_active_line_number", p.editor_active_line_number),
        ];
        failing.extend(below(
            theme,
            MIN_TEXT,
            &code,
            &[
                ("editor_bg", p.editor_bg),
                ("editor_active_line_bg", p.editor_active_line_bg),
            ],
        ));
    }
    assert!(
        failing.is_empty(),
        "text below 4.5:1:\n{}",
        failing.join("\n")
    );
}

#[test]
fn status_marks_and_the_focus_ring_reach_3_to_1_in_both_themes() {
    let mut failing = Vec::new();
    for (theme, p) in palettes() {
        let marks = [
            ("success", p.success),
            ("warning", p.warning),
            ("error", p.error),
            ("text_accent", p.text_accent),
            ("focus_ring", p.focus_ring),
        ];
        failing.extend(below(theme, MIN_MARK, &marks, &surfaces(&p)));
        failing.extend(below(theme, MIN_MARK, &marks, &[("element", p.element)]));
    }
    assert!(
        failing.is_empty(),
        "marks below 3:1:\n{}",
        failing.join("\n")
    );
}

/// gpui-kit paints `danger`, `success`, `warning` and `info` as text and icons (menu items,
/// alerts, tags, notifications), so they follow the text rule once Oxide's theme is applied.
#[gpui_kit::test]
fn the_kit_status_colours_read_as_text_in_both_themes(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let mut failing = Vec::new();
    for name in [THEME_OXIDE_DARK, THEME_OXIDE_LIGHT] {
        cx.update(|cx| {
            let appearance = Appearance {
                theme_name: name.to_string(),
                ..Appearance::default()
            };
            apply_theme(appearance, cx);
            let t = cx.theme();
            let backgrounds = [
                ("background", t.background),
                ("popover", t.popover),
                ("secondary", t.secondary),
            ];
            failing.extend(below(
                name,
                MIN_TEXT,
                &[
                    ("danger", t.danger),
                    ("success", t.success),
                    ("warning", t.warning),
                    ("info", t.info),
                    ("muted_foreground", t.muted_foreground),
                ],
                &backgrounds,
            ));
            failing.extend(below(
                name,
                MIN_TEXT,
                &[("button_danger_foreground", t.button_danger_foreground)],
                &[("button_danger", t.button_danger)],
            ));
        });
    }
    assert!(
        failing.is_empty(),
        "kit colours below 4.5:1:\n{}",
        failing.join("\n")
    );
}
