//! Declarative per-language bracket pairing and indentation rules. The app hands them to its
//! editor component.

use std::sync::LazyLock;

use regex::Regex;

/// An opening delimiter and its closing one.
pub type DelimiterPair = (&'static str, &'static str);

/// A pair the editor closes by itself when its opening delimiter is typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoClosingPair {
    pub open: &'static str,
    pub close: &'static str,
    pub skips_strings_and_comments: bool,
}

/// Which lines open a level of indentation and which close one.
#[derive(Debug, Clone)]
pub struct IndentationPatterns {
    pub increase: Regex,
    pub decrease: Regex,
}

/// The editing rules of one language. `None` keeps the editor's own default.
#[derive(Debug, Clone, Default)]
pub struct LanguageRules {
    pub brackets: Option<Vec<DelimiterPair>>,
    pub auto_closing_pairs: Option<Vec<AutoClosingPair>>,
    pub indentation: Option<IndentationPatterns>,
}

/// The editing rules for an editor language ID.
pub fn rules_for(language: &str) -> LanguageRules {
    match language {
        "rust" => c_like_rules(true, false, indent_rules(&RUST_INDENT)),
        "c" | "cpp" | "java" | "css" | "scss" | "swift" | "csharp" | "proto" => {
            c_like_rules(true, false, indent_rules(&C_LIKE_INDENT))
        }
        "typescript" | "tsx" | "javascript" | "go" => {
            c_like_rules(true, true, indent_rules(&C_LIKE_INDENT))
        }
        "json" => language_rules(
            vec![("{", "}"), ("[", "]")],
            [("{", "}"), ("[", "]"), ("\"", "\"")]
                .map(code_pair)
                .to_vec(),
            indent_rules(&C_LIKE_INDENT),
        ),
        "python" => language_rules(
            standard_brackets(),
            standard_code_pairs(true, false, false),
            indent_rules(&PYTHON_INDENT),
        ),
        "html" => {
            let mut pairs = standard_code_pairs(true, false, false);
            pairs.push(code_pair(("<!--", "-->")));
            language_rules(standard_brackets(), pairs, indent_rules(&HTML_INDENT))
        }
        "yaml" => language_rules(
            standard_brackets(),
            standard_code_pairs(true, false, false),
            indent_rules(&YAML_INDENT),
        ),
        "toml" => language_rules(
            standard_brackets(),
            standard_code_pairs(true, false, false),
            indent_rules(&TOML_INDENT),
        ),
        "bash" | "cmake" => language_rules(
            standard_brackets(),
            standard_code_pairs(true, true, false),
            indent_rules(&BASH_INDENT),
        ),
        "powershell" => language_rules(
            standard_brackets(),
            standard_code_pairs(true, false, false),
            indent_rules(&C_LIKE_INDENT),
        ),
        "sql" => c_like_rules(true, true, indent_rules(&SQL_INDENT)),
        "markdown" => language_rules(
            standard_brackets(),
            [
                ("(", ")"),
                ("[", "]"),
                ("{", "}"),
                ("\"", "\""),
                ("'", "'"),
                ("`", "`"),
            ]
            .map(plain_pair)
            .to_vec(),
            None,
        ),
        "diff" | "plaintext" => language_rules(Vec::new(), Vec::new(), None),
        _ => LanguageRules::default(),
    }
}

fn standard_brackets() -> Vec<DelimiterPair> {
    vec![("(", ")"), ("[", "]"), ("{", "}")]
}

/// A pair the editor does not close inside a string or a comment.
fn code_pair((open, close): DelimiterPair) -> AutoClosingPair {
    AutoClosingPair {
        open,
        close,
        skips_strings_and_comments: true,
    }
}

/// A pair the editor closes anywhere.
fn plain_pair((open, close): DelimiterPair) -> AutoClosingPair {
    AutoClosingPair {
        open,
        close,
        skips_strings_and_comments: false,
    }
}

fn standard_code_pairs(
    single_quote: bool,
    backtick: bool,
    block_comment: bool,
) -> Vec<AutoClosingPair> {
    let mut pairs = [("(", ")"), ("[", "]"), ("{", "}"), ("\"", "\"")]
        .map(code_pair)
        .to_vec();
    if single_quote {
        pairs.push(code_pair(("'", "'")));
    }
    if backtick {
        pairs.push(code_pair(("`", "`")));
    }
    if block_comment {
        pairs.push(code_pair(("/*", "*/")));
    }
    pairs
}

fn language_rules(
    brackets: Vec<DelimiterPair>,
    auto_closing_pairs: Vec<AutoClosingPair>,
    indentation: Option<IndentationPatterns>,
) -> LanguageRules {
    LanguageRules {
        brackets: Some(brackets),
        auto_closing_pairs: Some(auto_closing_pairs),
        indentation,
    }
}

fn c_like_rules(
    single_quote: bool,
    backtick: bool,
    indentation: Option<IndentationPatterns>,
) -> LanguageRules {
    language_rules(
        standard_brackets(),
        standard_code_pairs(single_quote, backtick, true),
        indentation,
    )
}

fn compile_indent_rules(increase: &str, decrease: &str) -> Option<IndentationPatterns> {
    let (Ok(increase), Ok(decrease)) = (Regex::new(increase), Regex::new(decrease)) else {
        return None;
    };
    Some(IndentationPatterns { increase, decrease })
}

fn indent_rules(cell: &LazyLock<Option<IndentationPatterns>>) -> Option<IndentationPatterns> {
    cell.as_ref().cloned()
}

static C_LIKE_INDENT: LazyLock<Option<IndentationPatterns>> =
    LazyLock::new(|| compile_indent_rules(r"[\{\(\[]\s*$", r"^\s*[\}\)\]]"));

static RUST_INDENT: LazyLock<Option<IndentationPatterns>> =
    LazyLock::new(|| compile_indent_rules(r"(?:[\{\(\[]|=>)\s*$", r"^\s*[\}\)\]]"));

static PYTHON_INDENT: LazyLock<Option<IndentationPatterns>> = LazyLock::new(|| {
    compile_indent_rules(
        r"[\{\(\[:]\s*(?:#.*)?$",
        r"^\s*(?:elif\b|else\b|except\b|finally\b|[\}\)\]])",
    )
});

static HTML_INDENT: LazyLock<Option<IndentationPatterns>> = LazyLock::new(|| {
    compile_indent_rules(
        r"(?:<[a-zA-Z][a-zA-Z0-9-]*(?:\s+[^>]*)?>|[\{\(\[])\s*$",
        r"^\s*(?:</[a-zA-Z][a-zA-Z0-9-]*>|[\}\)\]])",
    )
});

static YAML_INDENT: LazyLock<Option<IndentationPatterns>> =
    LazyLock::new(|| compile_indent_rules(r"(?::|[\{\[])\s*(?:#.*)?$", r"^\s*[\}\]]"));

static TOML_INDENT: LazyLock<Option<IndentationPatterns>> =
    LazyLock::new(|| compile_indent_rules(r"[\{\[]\s*(?:#.*)?$", r"^\s*[\}\]]"));

static BASH_INDENT: LazyLock<Option<IndentationPatterns>> = LazyLock::new(|| {
    compile_indent_rules(
        r"(?:[\{\(\[]|\b(?:then|do|else|elif))\s*(?:#.*)?$",
        r"^\s*(?:[\}\)\]]|\b(?:fi|done|else|elif|esac)\b)",
    )
});

static SQL_INDENT: LazyLock<Option<IndentationPatterns>> = LazyLock::new(|| {
    compile_indent_rules(
        r"(?i)(?:[\(\[]|\b(?:BEGIN|THEN|ELSE))\s*$",
        r"(?i)^\s*(?:[\)\]]|\b(?:END|ELSE)\b)",
    )
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::ALL_EDITOR_LANGUAGES;

    fn pair(rules: &LanguageRules, open: &str, close: &str) -> Option<AutoClosingPair> {
        rules
            .auto_closing_pairs
            .iter()
            .flatten()
            .find(|p| p.open == open && p.close == close)
            .copied()
    }

    fn increase(language: &str) -> Regex {
        rules_for(language)
            .indentation
            .expect("indentation patterns")
            .increase
    }

    #[test]
    fn every_supported_language_defines_its_auto_closing_pairs() {
        for &language in ALL_EDITOR_LANGUAGES {
            assert!(
                rules_for(language).auto_closing_pairs.is_some(),
                "language {language} should explicitly define auto_closing_pairs"
            );
        }
        let unknown = rules_for("cobol");
        assert!(unknown.brackets.is_none() && unknown.auto_closing_pairs.is_none());
    }

    #[test]
    fn c_like_languages_include_block_comments_and_expected_backticks() {
        for language in [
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
            let rules = rules_for(language);
            assert!(
                pair(&rules, "/*", "*/").is_some(),
                "{language} missing /* */ pair"
            );
        }
        for language in ["typescript", "javascript", "markdown", "bash", "go", "sql"] {
            let rules = rules_for(language);
            assert!(
                pair(&rules, "`", "`").is_some(),
                "{language} missing backtick pair"
            );
        }
        let json = rules_for("json");
        assert!(pair(&json, "\"", "\"").is_some());
        assert!(pair(&json, "'", "'").is_none());
        for language in ["plaintext", "diff"] {
            let rules = rules_for(language);
            assert_eq!(rules.auto_closing_pairs, Some(Vec::new()));
            assert_eq!(rules.brackets, Some(Vec::new()));
        }
    }

    #[test]
    fn markdown_closes_pairs_inside_strings_and_comments_and_code_does_not() {
        let rust = pair(&rules_for("rust"), "(", ")").expect("rust parens");
        assert!(rust.skips_strings_and_comments);
        let markdown = pair(&rules_for("markdown"), "(", ")").expect("markdown parens");
        assert!(!markdown.skips_strings_and_comments);
        assert!(pair(&rules_for("html"), "<!--", "-->").is_some());
    }

    #[test]
    fn language_indentation_rules_compile_and_match_openers() {
        let rust = increase("rust");
        assert!(rust.is_match("fn main() {"));
        assert!(rust.is_match("    Some(x) => "));

        let python = increase("python");
        assert!(python.is_match("def foo():"));
        assert!(python.is_match("if ok:  # check"));

        assert!(increase("bash").is_match("if [ -f x ]; then"));
    }
}
