//! Declarative per-language bracket pairing and indentation rules for the Code workbench.

use std::sync::LazyLock;

use gpui_kit::App;
use gpui_kit::component::input::{
    AutoClosingPair, BracketPair, IndentationRules, SyntaxContext, language_config::LanguageConfig,
    set_language_config,
};
use regex::Regex;

use oxide_code::languages::ALL_EDITOR_LANGUAGES;

/// Registers Oxide's declarative `LanguageConfig` rules for every supported editor
/// language at application startup.
pub fn register_language_rules(cx: &mut App) {
    for &lang in ALL_EDITOR_LANGUAGES {
        set_language_config(lang, language_config_for(lang), cx);
    }
}

/// Returns the declarative `LanguageConfig` for an Oxide editor language ID.
pub fn language_config_for(language: &str) -> LanguageConfig {
    match language {
        "rust" => c_like_config(true, false, indent_rules(&RUST_INDENT)),
        "c" | "cpp" | "java" | "css" | "scss" | "swift" | "csharp" | "proto" => {
            c_like_config(true, false, indent_rules(&C_LIKE_INDENT))
        }
        "typescript" | "tsx" | "javascript" | "go" => {
            c_like_config(true, true, indent_rules(&C_LIKE_INDENT))
        }
        "json" => LanguageConfig::default()
            .brackets([BracketPair::new("{", "}"), BracketPair::new("[", "]")])
            .auto_closing_pairs(
                [
                    AutoClosingPair::new("{", "}"),
                    AutoClosingPair::new("[", "]"),
                    AutoClosingPair::new("\"", "\""),
                ]
                .into_iter()
                .map(|p| p.not_in([SyntaxContext::String, SyntaxContext::Comment])),
            )
            .indentation_rules_opt(indent_rules(&C_LIKE_INDENT)),
        "python" => LanguageConfig::default()
            .brackets(standard_brackets())
            .auto_closing_pairs(standard_code_pairs(true, false, false))
            .indentation_rules_opt(indent_rules(&PYTHON_INDENT)),
        "html" => {
            let mut pairs = standard_code_pairs(true, false, false);
            pairs.push(
                AutoClosingPair::new("<!--", "-->")
                    .not_in([SyntaxContext::String, SyntaxContext::Comment]),
            );
            LanguageConfig::default()
                .brackets(standard_brackets())
                .auto_closing_pairs(pairs)
                .indentation_rules_opt(indent_rules(&HTML_INDENT))
        }
        "yaml" => LanguageConfig::default()
            .brackets(standard_brackets())
            .auto_closing_pairs(standard_code_pairs(true, false, false))
            .indentation_rules_opt(indent_rules(&YAML_INDENT)),
        "toml" => LanguageConfig::default()
            .brackets(standard_brackets())
            .auto_closing_pairs(standard_code_pairs(true, false, false))
            .indentation_rules_opt(indent_rules(&TOML_INDENT)),
        "bash" | "cmake" => LanguageConfig::default()
            .brackets(standard_brackets())
            .auto_closing_pairs(standard_code_pairs(true, true, false))
            .indentation_rules_opt(indent_rules(&BASH_INDENT)),
        "powershell" => LanguageConfig::default()
            .brackets(standard_brackets())
            .auto_closing_pairs(standard_code_pairs(true, false, false))
            .indentation_rules_opt(indent_rules(&C_LIKE_INDENT)),
        "sql" => c_like_config(true, true, indent_rules(&SQL_INDENT)),
        "markdown" => LanguageConfig::default()
            .brackets(standard_brackets())
            .auto_closing_pairs([
                AutoClosingPair::new("(", ")"),
                AutoClosingPair::new("[", "]"),
                AutoClosingPair::new("{", "}"),
                AutoClosingPair::new("\"", "\""),
                AutoClosingPair::new("'", "'"),
                AutoClosingPair::new("`", "`"),
            ]),
        "diff" | "plaintext" => LanguageConfig::default()
            .brackets([])
            .auto_closing_pairs([]),
        _ => LanguageConfig::default(),
    }
}

fn standard_brackets() -> Vec<BracketPair> {
    vec![
        BracketPair::new("(", ")"),
        BracketPair::new("[", "]"),
        BracketPair::new("{", "}"),
    ]
}

fn standard_code_pairs(
    single_quote: bool,
    backtick: bool,
    block_comment: bool,
) -> Vec<AutoClosingPair> {
    let mut pairs = vec![
        AutoClosingPair::new("(", ")").not_in([SyntaxContext::String, SyntaxContext::Comment]),
        AutoClosingPair::new("[", "]").not_in([SyntaxContext::String, SyntaxContext::Comment]),
        AutoClosingPair::new("{", "}").not_in([SyntaxContext::String, SyntaxContext::Comment]),
        AutoClosingPair::new("\"", "\"").not_in([SyntaxContext::String, SyntaxContext::Comment]),
    ];
    if single_quote {
        pairs.push(
            AutoClosingPair::new("'", "'").not_in([SyntaxContext::String, SyntaxContext::Comment]),
        );
    }
    if backtick {
        pairs.push(
            AutoClosingPair::new("`", "`").not_in([SyntaxContext::String, SyntaxContext::Comment]),
        );
    }
    if block_comment {
        pairs.push(
            AutoClosingPair::new("/*", "*/")
                .not_in([SyntaxContext::String, SyntaxContext::Comment]),
        );
    }
    pairs
}

fn c_like_config(
    single_quote: bool,
    backtick: bool,
    rules: Option<IndentationRules>,
) -> LanguageConfig {
    LanguageConfig::default()
        .brackets(standard_brackets())
        .auto_closing_pairs(standard_code_pairs(single_quote, backtick, true))
        .indentation_rules_opt(rules)
}

trait LanguageConfigExt {
    fn indentation_rules_opt(self, rules: Option<IndentationRules>) -> Self;
}

impl LanguageConfigExt for LanguageConfig {
    fn indentation_rules_opt(self, rules: Option<IndentationRules>) -> Self {
        match rules {
            Some(r) => self.indentation_rules(r),
            None => self,
        }
    }
}

fn compile_indent_rules(increase: &str, decrease: &str) -> Option<IndentationRules> {
    let (Ok(inc), Ok(dec)) = (Regex::new(increase), Regex::new(decrease)) else {
        return None;
    };
    Some(IndentationRules::new(inc, dec))
}

fn indent_rules(cell: &LazyLock<Option<IndentationRules>>) -> Option<IndentationRules> {
    cell.as_ref().cloned()
}

static C_LIKE_INDENT: LazyLock<Option<IndentationRules>> =
    LazyLock::new(|| compile_indent_rules(r"[\{\(\[]\s*$", r"^\s*[\}\)\]]"));

static RUST_INDENT: LazyLock<Option<IndentationRules>> =
    LazyLock::new(|| compile_indent_rules(r"(?:[\{\(\[]|=>)\s*$", r"^\s*[\}\)\]]"));

static PYTHON_INDENT: LazyLock<Option<IndentationRules>> = LazyLock::new(|| {
    compile_indent_rules(
        r"[\{\(\[:]\s*(?:#.*)?$",
        r"^\s*(?:elif\b|else\b|except\b|finally\b|[\}\)\]])",
    )
});

static HTML_INDENT: LazyLock<Option<IndentationRules>> = LazyLock::new(|| {
    compile_indent_rules(
        r"(?:<[a-zA-Z][a-zA-Z0-9-]*(?:\s+[^>]*)?>|[\{\(\[])\s*$",
        r"^\s*(?:</[a-zA-Z][a-zA-Z0-9-]*>|[\}\)\]])",
    )
});

static YAML_INDENT: LazyLock<Option<IndentationRules>> =
    LazyLock::new(|| compile_indent_rules(r"(?::|[\{\[])\s*(?:#.*)?$", r"^\s*[\}\]]"));

static TOML_INDENT: LazyLock<Option<IndentationRules>> =
    LazyLock::new(|| compile_indent_rules(r"[\{\[]\s*(?:#.*)?$", r"^\s*[\}\]]"));

static BASH_INDENT: LazyLock<Option<IndentationRules>> = LazyLock::new(|| {
    compile_indent_rules(
        r"(?:[\{\(\[]|\b(?:then|do|else|elif))\s*(?:#.*)?$",
        r"^\s*(?:[\}\)\]]|\b(?:fi|done|else|elif|esac)\b)",
    )
});

static SQL_INDENT: LazyLock<Option<IndentationRules>> = LazyLock::new(|| {
    compile_indent_rules(
        r"(?i)(?:[\(\[]|\b(?:BEGIN|THEN|ELSE))\s*$",
        r"(?i)^\s*(?:[\)\]]|\b(?:END|ELSE)\b)",
    )
});

#[cfg(test)]
mod tests {
    use super::*;

    fn has_pair(cfg: &LanguageConfig, open: &str, close: &str) -> bool {
        cfg.auto_closing_pairs
            .as_ref()
            .is_some_and(|pairs| pairs.iter().any(|p| p.open == open && p.close == close))
    }

    #[test]
    fn every_supported_language_has_valid_config() {
        for &lang in ALL_EDITOR_LANGUAGES {
            let cfg = language_config_for(lang);
            assert!(
                cfg.auto_closing_pairs.is_some(),
                "language {lang} should explicitly define auto_closing_pairs"
            );
        }
    }

    #[test]
    fn c_like_languages_include_block_comments_and_expected_backticks() {
        for lang in [
            "rust",
            "c",
            "cpp",
            "typescript",
            "javascript",
            "go",
            "java",
            "css",
            "scss",
            "sql",
        ] {
            let cfg = language_config_for(lang);
            assert!(has_pair(&cfg, "/*", "*/"), "{lang} missing /* */ pair");
        }
        for lang in ["typescript", "javascript", "markdown", "bash", "go", "sql"] {
            let cfg = language_config_for(lang);
            assert!(has_pair(&cfg, "`", "`"), "{lang} missing backtick pair");
        }
        let json = language_config_for("json");
        assert!(has_pair(&json, "\"", "\""));
        assert!(!has_pair(&json, "'", "'"));
        assert!(
            language_config_for("plaintext")
                .auto_closing_pairs
                .as_ref()
                .is_some_and(Vec::is_empty)
        );
        assert!(
            language_config_for("diff")
                .auto_closing_pairs
                .as_ref()
                .is_some_and(Vec::is_empty)
        );
    }

    #[test]
    fn language_indentation_rules_compile_and_match_openers() {
        let rust_inc = language_config_for("rust")
            .indentation_rules
            .expect("rust indent")
            .increase_indent_pattern
            .expect("rust inc");
        assert!(rust_inc.is_match("fn main() {"));
        assert!(rust_inc.is_match("    Some(x) => "));

        let py_inc = language_config_for("python")
            .indentation_rules
            .expect("python indent")
            .increase_indent_pattern
            .expect("python inc");
        assert!(py_inc.is_match("def foo():"));
        assert!(py_inc.is_match("if ok:  # check"));

        let bash_inc = language_config_for("bash")
            .indentation_rules
            .expect("bash indent")
            .increase_indent_pattern
            .expect("bash inc");
        assert!(bash_inc.is_match("if [ -f x ]; then"));
    }
}
