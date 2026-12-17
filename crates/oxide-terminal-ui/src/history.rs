//! A command the user ran, and how history search matches it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandHistory {
    pub command: String,
    pub at: i64,
    pub exit_code: Option<i32>,
}

pub fn history_matches(command: &str, query: &str, prefix: bool) -> bool {
    let value = command.to_ascii_lowercase();
    let needle = query.to_ascii_lowercase();
    if prefix {
        return value.starts_with(&needle);
    }
    let mut rest = value.as_str();
    for ch in needle.chars() {
        let Some(idx) = rest.find(ch) else {
            return false;
        };
        rest = &rest[idx + ch.len_utf8()..];
    }
    true
}
