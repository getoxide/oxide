//! Hands `oxide-code`'s per-language editing rules to the editor component.

use std::collections::HashSet;

use gpui_kit::component::input::{
    AutoClosingPair, BracketPair, IndentationRules, SyntaxContext, language_config::LanguageConfig,
    set_language_config,
};
use gpui_kit::{App, Global};
use oxide_code::language_rules::{LanguageRules, rules_for};
use oxide_code::languages::ALL_EDITOR_LANGUAGES;

#[derive(Default)]
pub struct RegisteredLanguages(HashSet<String>);
impl Global for RegisteredLanguages {}

/// Registers one language's editing rules the first time it is demanded.
pub fn ensure_language_rules(language: &str, cx: &mut App) {
    let newly_registered = cx
        .default_global::<RegisteredLanguages>()
        .0
        .insert(language.to_string());
    if newly_registered {
        set_language_config(language, language_config(rules_for(language)), cx);
    }
}

/// Registers the editing rules of every supported editor language.
pub fn register_language_rules(cx: &mut App) {
    for &lang in ALL_EDITOR_LANGUAGES {
        set_language_config(lang, language_config(rules_for(lang)), cx);
    }
}

fn language_config(rules: LanguageRules) -> LanguageConfig {
    let mut config = LanguageConfig::default();
    if let Some(brackets) = rules.brackets {
        config = config.brackets(
            brackets
                .into_iter()
                .map(|(open, close)| BracketPair::new(open, close)),
        );
    }
    if let Some(pairs) = rules.auto_closing_pairs {
        config = config.auto_closing_pairs(pairs.into_iter().map(|pair| {
            let closed = AutoClosingPair::new(pair.open, pair.close);
            if pair.skips_strings_and_comments {
                closed.not_in([SyntaxContext::String, SyntaxContext::Comment])
            } else {
                closed
            }
        }));
    }
    if let Some(patterns) = rules.indentation {
        config =
            config.indentation_rules(IndentationRules::new(patterns.increase, patterns.decrease));
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::input::{Editor, EditorState, Position};
    use gpui_kit::{
        AppContext as _, Context, Entity, EntityInputHandler as _, IntoElement, ParentElement as _,
        Render, Styled as _, TestAppContext, VisualContext as _, Window, div,
    };

    struct EditorHarness {
        state: Entity<EditorState>,
    }

    impl Render for EditorHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(Editor::new(&self.state))
        }
    }

    #[gpui_kit::test]
    fn lazy_registration_applies_rules_on_first_demand(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut state = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            ensure_language_rules("rust", cx);
            let editor = cx.new(|cx| EditorState::new(window, cx).language("rust"));
            editor.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx);
                assert_eq!(state.text().to_string(), "()");
                state.set_value("{}", window, cx);
                state.set_cursor_position(Position::new(0, 1), window, cx);
            });
            state = Some(editor.clone());
            EditorHarness { state: editor }
        });
        let state = state.expect("editor state");
        cx.focus(&state);
        cx.simulate_keystrokes("enter");
        cx.read(|cx| {
            assert_eq!(state.read(cx).text().to_string(), "{\n  \n}");
        });
        cx.update(|window, cx| {
            state.update(cx, |state, cx| {
                state.set_value("fn main() {", window, cx);
                state.set_cursor_position(Position::new(0, 11), window, cx);
            });
        });
        cx.simulate_keystrokes("enter");
        cx.read(|cx| {
            assert_eq!(state.read(cx).text().to_string(), "fn main() {\n  ");
        });
    }

    #[gpui_kit::test]
    fn repeated_lazy_registration_does_not_replace_a_newer_configuration(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            ensure_language_rules("rust", cx);
            ensure_language_rules("rust", cx);
        });
        cx.add_window_view(|window, cx| {
            set_language_config(
                "rust",
                LanguageConfig::default().auto_closing_pairs([AutoClosingPair::new("«", "»")]),
                cx,
            );
            ensure_language_rules("rust", cx);
            let state = cx.new(|cx| EditorState::new(window, cx).language("rust"));
            state.update(cx, |state, cx| {
                state.replace_text_in_range(None, "«", window, cx);
                assert_eq!(state.text().to_string(), "«»");
            });
            EditorHarness { state }
        });
    }

    #[gpui_kit::test]
    fn unknown_language_registration_keeps_editor_defaults(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.add_window_view(|window, cx| {
            ensure_language_rules("cobol", cx);
            let state = cx.new(|cx| EditorState::new(window, cx).language("cobol"));
            state.update(cx, |state, cx| {
                state.replace_text_in_range(None, "(", window, cx);
                assert_eq!(state.text().to_string(), "()");
            });
            EditorHarness { state }
        });
    }

    #[test]
    fn rules_become_the_editor_configuration() {
        let rust = language_config(rules_for("rust"));
        assert_eq!(rust.brackets.len(), 3);
        let pairs = rust.auto_closing_pairs.expect("rust pairs");
        let block = AutoClosingPair::new("/*", "*/")
            .not_in([SyntaxContext::String, SyntaxContext::Comment]);
        assert!(pairs.contains(&block));
        let indentation = rust.indentation_rules.expect("rust indentation");
        assert!(
            indentation
                .increase_indent_pattern
                .is_some_and(|p| p.is_match("fn main() {"))
        );
        assert!(
            indentation
                .decrease_indent_pattern
                .is_some_and(|p| p.is_match("    }"))
        );

        let markdown = language_config(rules_for("markdown"));
        assert!(
            markdown
                .auto_closing_pairs
                .expect("markdown pairs")
                .contains(&AutoClosingPair::new("(", ")"))
        );

        let plain = language_config(rules_for("plaintext"));
        assert!(plain.brackets.is_empty());
        assert_eq!(plain.auto_closing_pairs, Some(Vec::new()));
    }

    #[test]
    fn a_language_without_rules_keeps_the_editor_defaults() {
        let unknown = language_config(rules_for("cobol"));
        let default = LanguageConfig::default();
        assert_eq!(unknown.brackets, default.brackets);
        assert_eq!(unknown.auto_closing_pairs, default.auto_closing_pairs);
        assert!(unknown.indentation_rules.is_none());
    }
}
