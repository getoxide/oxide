//! OSC 633 Command block parser and command history matching.

use serde::{Deserialize, Serialize};

const PREFIX: &str = "\x1b]633;Oxide;";
const MAX_PENDING_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockEvent {
    Output(String),
    Start {
        token: String,
    },
    End {
        token: String,
        exit_code: i32,
        cwd: String,
    },
    Closed,
}

/// Incremental parser for Oxide's OSC 633 shell markers, resilient to chunk splits.
#[derive(Default)]
pub struct BlockParser {
    pending: String,
}

impl BlockParser {
    pub fn push(&mut self, text: &str) -> Vec<BlockEvent> {
        self.pending.push_str(text);
        let mut events = Vec::new();

        while !self.pending.is_empty() {
            let Some(start) = self.pending.find(PREFIX) else {
                let mut keep = 0;
                for n in 1..PREFIX.len() {
                    if self.pending.ends_with(&PREFIX[..n]) {
                        keep = n;
                    }
                }
                let cut = self.pending.len() - keep;
                if cut > 0 {
                    events.push(BlockEvent::Output(self.pending[..cut].to_string()));
                }
                if keep > 0 {
                    self.pending = self.pending[cut..].to_string();
                } else {
                    self.pending.clear();
                }
                break;
            };

            if start > 0 {
                events.push(BlockEvent::Output(self.pending[..start].to_string()));
                self.pending = self.pending[start..].to_string();
            }

            let Some(rel_end) = self.pending[PREFIX.len()..].find('\x07') else {
                if self.pending.len() > MAX_PENDING_BYTES {
                    events.push(BlockEvent::Output(std::mem::take(&mut self.pending)));
                }
                break;
            };
            let end = PREFIX.len() + rel_end;
            let payload = self.pending[PREFIX.len()..end].to_string();
            self.pending = self.pending[end + 1..].to_string();

            let parts: Vec<&str> = payload.split(';').collect();
            if parts.first() == Some(&"closed") {
                events.push(BlockEvent::Closed);
            } else if parts.get(1) == Some(&"start")
                && let Some(token) = parts.first()
            {
                events.push(BlockEvent::Start {
                    token: (*token).to_string(),
                });
            } else if parts.get(1) == Some(&"end")
                && let Some(code_str) = parts.get(2)
                && let Ok(exit_code) = code_str.parse::<i32>()
                && let Some(token) = parts.first()
            {
                let cwd = if parts.len() > 3 {
                    parts[3..].join(";")
                } else {
                    String::new()
                };
                events.push(BlockEvent::End {
                    token: (*token).to_string(),
                    exit_code,
                    cwd,
                });
            }
        }

        events
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_osc_633_markers_across_chunks() {
        let mut parser = BlockParser::default();
        assert_eq!(
            parser.push("hello \x1b]633;Ox"),
            vec![BlockEvent::Output("hello ".to_string())]
        );
        assert_eq!(
            parser.push("ide;tok1;start\x07world\x1b]633;Oxide;tok1;end;0;/tmp;a\x07"),
            vec![
                BlockEvent::Start {
                    token: "tok1".to_string()
                },
                BlockEvent::Output("world".to_string()),
                BlockEvent::End {
                    token: "tok1".to_string(),
                    exit_code: 0,
                    cwd: "/tmp;a".to_string(),
                }
            ]
        );
    }
}
