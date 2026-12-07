//! File extension to editor language, tree-sitter grammar, and managed LSP server mapping.

/// Maps a file path's extension to Oxide's editor language ID.
pub fn editor_language(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "py" => "python",
        "rs" => "rust",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" => "cpp",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" | "mjs" => "javascript",
        "json" => "json",
        "css" => "css",
        "scss" => "scss",
        "html" => "html",
        "md" => "markdown",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "sh" => "bash",
        "ps1" => "powershell",
        "sql" => "sql",
        "go" => "go",
        "java" => "java",
        "diff" | "patch" => "diff",
        _ => "plaintext",
    }
}

/// Maps an editor language ID to `oxide-core`'s managed LSP server language key.
pub fn server_language(language: &str) -> Option<&'static str> {
    match language {
        "c" | "cpp" => Some("cpp"),
        "javascript" | "typescript" => Some("typescript"),
        "python" => Some("python"),
        "rust" => Some("rust"),
        "java" => Some("java"),
        _ => None,
    }
}

/// Returns whether Oxide has a built-in one-click installer for `server_lang`.
pub fn has_builtin_installer(server_lang: &str) -> bool {
    matches!(server_lang, "python" | "typescript" | "cpp" | "rust")
}

/// Resolves the LSP server language key for `language`, checking built-ins and
/// user-configured custom language servers.
pub fn effective_server_language(language: &str, custom_languages: &[String]) -> Option<String> {
    if let Some(builtin) = server_language(language) {
        return Some(builtin.to_string());
    }
    let normalized = language.trim().to_ascii_lowercase();
    custom_languages
        .iter()
        .find(|custom| custom.eq_ignore_ascii_case(&normalized))
        .cloned()
}

pub fn language_display_label(language: &str) -> &'static str {
    match language {
        "python" => "Python",
        "rust" => "Rust",
        "c" => "C",
        "cpp" => "C++",
        "typescript" => "TypeScript",
        "javascript" => "JavaScript",
        "json" => "JSON",
        "css" => "CSS",
        "scss" => "SCSS",
        "html" => "HTML",
        "markdown" => "Markdown",
        "yaml" => "YAML",
        "toml" => "TOML",
        "bash" => "Shell",
        "powershell" => "PowerShell",
        "sql" => "SQL",
        "go" => "Go",
        "java" => "Java",
        "diff" => "Diff",
        _ => "Plain Text",
    }
}

pub const ALL_EDITOR_LANGUAGES: &[&str] = &[
    "plaintext",
    "rust",
    "python",
    "typescript",
    "javascript",
    "c",
    "cpp",
    "json",
    "toml",
    "yaml",
    "markdown",
    "html",
    "css",
    "scss",
    "bash",
    "powershell",
    "sql",
    "go",
    "java",
    "diff",
];
