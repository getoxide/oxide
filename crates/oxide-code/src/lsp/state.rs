//! What a language server is doing, and how a failure to run one is worded.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageServerStatus {
    Ready,
    Connecting,
    NotInstalled,
    Stopped,
}

impl LanguageServerStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Connecting => "Connecting",
            Self::NotInstalled => "Not installed",
            Self::Stopped => "Stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageServerState {
    pub status: LanguageServerStatus,
    pub message: Option<String>,
}

pub fn server_language_display_name(server_lang: &str) -> std::borrow::Cow<'static, str> {
    use std::borrow::Cow;
    match server_lang {
        "rust" => Cow::Borrowed("Rust"),
        "python" => Cow::Borrowed("Python"),
        "typescript" => Cow::Borrowed("TypeScript"),
        "cpp" => Cow::Borrowed("C/C++"),
        "java" => Cow::Borrowed("Java"),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = String::new();
                    out.extend(first.to_uppercase());
                    out.push_str(chars.as_str());
                    Cow::Owned(out)
                }
                None => Cow::Borrowed("Language"),
            }
        }
    }
}

/// Memory-bounded default settings sent to `rust-analyzer` via `workspace/configuration` and
/// `initializationOptions`.
pub fn rust_analyzer_settings() -> serde_json::Value {
    let threads = std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(1, 4))
        .unwrap_or(2);
    serde_json::json!({
        "cachePriming": { "enable": false },
        "lru": { "capacity": 64 },
        "numThreads": threads,
        "cargo": { "targetDir": true },
        "files": { "excludeDirs": [".git", "target", "node_modules"] }
    })
}

pub fn server_binary_display_name(server_lang: &str) -> &'static str {
    match server_lang {
        "rust" => "rust-analyzer",
        "python" => "Pyright",
        "typescript" => "typescript-language-server",
        "cpp" => "clangd",
        "java" => "jdtls",
        _ => "LSP",
    }
}

pub fn not_installed_state(server_lang: &str) -> LanguageServerState {
    LanguageServerState {
        status: LanguageServerStatus::NotInstalled,
        message: Some(format!(
            "{} language server is not installed.",
            server_language_display_name(server_lang)
        )),
    }
}

pub fn classify_server_failure(server_lang: &str, raw: Option<&str>) -> LanguageServerState {
    let text = raw.unwrap_or("").to_ascii_lowercase();
    let missing_markers = [
        "unknown binary",
        "is not installed for the toolchain",
        "is not installed",
        "no such file or directory",
        "cannot find the file",
        "program not found",
        "command not found",
        "not found",
        "enoent",
    ];
    if missing_markers.iter().any(|m| text.contains(m)) {
        return not_installed_state(server_lang);
    }

    let name = server_language_display_name(server_lang);
    let message = if text.contains("timed out") {
        format!("{name} language server took too long to start.")
    } else if text.contains("permission denied")
        || text.contains("access is denied")
        || text.contains("eacces")
    {
        format!("{name} language server could not be executed (permission denied).")
    } else {
        format!("{name} language server stopped unexpectedly.")
    };

    LanguageServerState {
        status: LanguageServerStatus::Stopped,
        message: Some(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_server_failure_maps_missing_binaries_and_errors_to_friendly_messages() {
        assert_eq!(
            classify_server_failure(
                "rust",
                Some(
                    "error: Unknown binary 'rust-analyzer' in official toolchain '1.100.1-aarch64-apple-darwin'."
                )
            ),
            LanguageServerState {
                status: LanguageServerStatus::NotInstalled,
                message: Some("Rust language server is not installed.".to_string()),
            }
        );

        assert_eq!(
            classify_server_failure(
                "rust",
                Some("error: 'rust-analyzer' is not installed for the toolchain 'stable'")
            ),
            LanguageServerState {
                status: LanguageServerStatus::NotInstalled,
                message: Some("Rust language server is not installed.".to_string()),
            }
        );

        assert_eq!(
            classify_server_failure("rust", Some("LSP request timed out")),
            LanguageServerState {
                status: LanguageServerStatus::Stopped,
                message: Some("Rust language server took too long to start.".to_string()),
            }
        );

        assert_eq!(
            classify_server_failure("python", Some("Permission denied (os error 13)")),
            LanguageServerState {
                status: LanguageServerStatus::Stopped,
                message: Some(
                    "Python language server could not be executed (permission denied).".to_string()
                ),
            }
        );

        assert_eq!(
            classify_server_failure("typescript", Some("segfault in worker")),
            LanguageServerState {
                status: LanguageServerStatus::Stopped,
                message: Some("TypeScript language server stopped unexpectedly.".to_string()),
            }
        );

        assert_eq!(
            classify_server_failure("typescript", None),
            LanguageServerState {
                status: LanguageServerStatus::Stopped,
                message: Some("TypeScript language server stopped unexpectedly.".to_string()),
            }
        );
    }
}
