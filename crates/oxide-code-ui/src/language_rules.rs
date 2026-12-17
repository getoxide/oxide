//! Hands `oxide-code`'s per-language editing rules to the editor component.

use gpui_kit::App;
use gpui_kit::component::input::{
    AutoClosingPair, BracketPair, IndentationRules, SyntaxContext, language_config::LanguageConfig,
    set_language_config,
};
use oxide_code::language_rules::{LanguageRules, rules_for};
use oxide_code::languages::ALL_EDITOR_LANGUAGES;

/// Registers the editing rules of every supported editor language at application startup.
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
