//! OSC 633 Command block parser, alternate-screen output filter, and command history matching.

use std::borrow::Cow;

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
}

/// Incremental parser for Oxide's OSC 633 shell markers, resilient to chunk splits. See the marker
/// contract in `oxide_platform::terminal` (`crates/oxide-platform/src/terminal.rs`).
#[derive(Default)]
pub struct BlockParser {
    pending: String,
}

impl BlockParser {
    pub fn push(&mut self, text: &str) -> Vec<BlockEvent> {
        if self.pending.is_empty() && !text.contains(PREFIX) {
            let mut keep = 0;
            for n in 1..PREFIX.len() {
                if text.ends_with(&PREFIX[..n]) {
                    keep = n;
                }
            }
            let cut = text.len() - keep;
            if keep > 0 {
                self.pending.push_str(&text[cut..]);
            }
            return if cut > 0 {
                vec![BlockEvent::Output(text[..cut].to_string())]
            } else {
                Vec::new()
            };
        }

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
                    if self.pending.capacity() > 64 * 1024 {
                        self.pending.shrink_to_fit();
                    }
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
            if parts.get(1) == Some(&"start")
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AltScreenSplit {
    pub main: String,
    pub alt: String,
    pub used_alt: bool,
}

const ALT_ENTER_SEQS: [&str; 3] = ["\x1b[?1049h", "\x1b[?1047h", "\x1b[?47h"];
const ALT_EXIT_SEQS: [&str; 3] = ["\x1b[?1049l", "\x1b[?1047l", "\x1b[?47l"];
const ALL_ALT_SEQS: [&str; 6] = [
    "\x1b[?1049h",
    "\x1b[?1047h",
    "\x1b[?47h",
    "\x1b[?1049l",
    "\x1b[?1047l",
    "\x1b[?47l",
];

/// Splits command block output into normal-screen (`main`) and alternate-screen (`alt`) segments
/// across arbitrary chunk boundaries so TUI frames like `btop` do not pollute block scrollback.
#[derive(Default)]
pub struct AltScreenFilter {
    in_alt: bool,
    used_alt: bool,
    pending: String,
}

impl AltScreenFilter {
    pub fn reset(&mut self) {
        self.in_alt = false;
        self.used_alt = false;
        self.pending.clear();
    }

    pub fn push(&mut self, text: &str) -> AltScreenSplit {
        if self.pending.is_empty() && !text.contains("\x1b[?") {
            let mut keep = 0;
            for seq in ALL_ALT_SEQS {
                for n in 1..seq.len() {
                    if text.ends_with(&seq[..n]) {
                        keep = keep.max(n);
                    }
                }
            }
            let cut = text.len() - keep;
            if keep > 0 {
                self.pending.push_str(&text[cut..]);
            }
            let mut out = AltScreenSplit {
                used_alt: self.used_alt,
                ..Default::default()
            };
            if cut > 0 {
                if self.in_alt {
                    out.alt.push_str(&text[..cut]);
                } else {
                    out.main.push_str(&text[..cut]);
                }
            }
            return out;
        }

        self.pending.push_str(text);
        let mut out = AltScreenSplit {
            used_alt: self.used_alt,
            ..Default::default()
        };

        while !self.pending.is_empty() {
            let mut next_match: Option<(usize, usize, bool)> = None;
            if self.pending.contains("\x1b[?") {
                for seq in ALT_ENTER_SEQS {
                    if let Some(pos) = self.pending.find(seq)
                        && next_match.is_none_or(|(best, _, _)| pos < best)
                    {
                        next_match = Some((pos, seq.len(), true));
                    }
                }
                for seq in ALT_EXIT_SEQS {
                    if let Some(pos) = self.pending.find(seq)
                        && next_match.is_none_or(|(best, _, _)| pos < best)
                    {
                        next_match = Some((pos, seq.len(), false));
                    }
                }
            }

            let Some((pos, seq_len, entering)) = next_match else {
                let mut keep = 0;
                for seq in ALL_ALT_SEQS {
                    for n in 1..seq.len() {
                        if self.pending.ends_with(&seq[..n]) {
                            keep = keep.max(n);
                        }
                    }
                }
                let cut = self.pending.len() - keep;
                if cut > 0 {
                    let chunk = &self.pending[..cut];
                    if self.in_alt {
                        out.alt.push_str(chunk);
                    } else {
                        out.main.push_str(chunk);
                    }
                }
                if keep > 0 {
                    self.pending = self.pending[cut..].to_string();
                } else {
                    self.pending.clear();
                    if self.pending.capacity() > 64 * 1024 {
                        self.pending.shrink_to_fit();
                    }
                }
                break;
            };

            if pos > 0 {
                let before = &self.pending[..pos];
                if self.in_alt {
                    out.alt.push_str(before);
                } else {
                    out.main.push_str(before);
                }
            }

            let seq_str = &self.pending[pos..pos + seq_len];
            out.alt.push_str(seq_str);
            self.in_alt = entering;
            if entering {
                self.used_alt = true;
                out.used_alt = true;
            }
            self.pending = self.pending[pos + seq_len..].to_string();
        }

        out
    }
}

/// Normalizes `\x1b[?1047h` / `\x1b[?1047l` into `\x1b[?47h` / `\x1b[?47l` so `vt100` enters
/// and exits alternate-screen mode for programs that use mode 1047 instead of 1049.
pub fn normalize_vt_sequences(bytes: &[u8]) -> Cow<'_, [u8]> {
    const ENTER_1047: &[u8] = b"\x1b[?1047h";
    const EXIT_1047: &[u8] = b"\x1b[?1047l";

    let has_enter = bytes.windows(ENTER_1047.len()).any(|w| w == ENTER_1047);
    let has_exit = bytes.windows(EXIT_1047.len()).any(|w| w == EXIT_1047);
    if !has_enter && !has_exit {
        return Cow::Borrowed(bytes);
    }

    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(ENTER_1047) {
            out.extend_from_slice(b"\x1b[?47h");
            i += ENTER_1047.len();
        } else if bytes[i..].starts_with(EXIT_1047) {
            out.extend_from_slice(b"\x1b[?47l");
            i += EXIT_1047.len();
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Cow::Owned(out)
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

    #[test]
    fn ignores_the_markers_the_app_has_no_use_for_and_a_printed_closed_one() {
        let mut parser = BlockParser::default();
        // The shell's end is the end of Core's channel, so a `closed` marker is only something a
        // program printed: it is consumed, and the view stays as it is.
        assert_eq!(
            parser.push("a\x1b]633;Oxide;prompt;/tmp\x07b\x1b]633;Oxide;complete;7;e30=\x07c\x1b]633;Oxide;closed\x07"),
            vec![
                BlockEvent::Output("a".to_string()),
                BlockEvent::Output("b".to_string()),
                BlockEvent::Output("c".to_string()),
            ]
        );
        // An end whose exit code is not a number is dropped, not guessed.
        assert_eq!(parser.push("\x1b]633;Oxide;t;end;x;/tmp\x07"), vec![]);
    }

    #[test]
    fn an_unfinished_marker_past_8_kib_is_shown_as_output() {
        let mut parser = BlockParser::default();
        let text = format!("{PREFIX}{}", "x".repeat(MAX_PENDING_BYTES));
        assert_eq!(parser.push(&text), vec![BlockEvent::Output(text)]);
        assert_eq!(
            parser.push("\x1b]633;Oxide;t;start\x07"),
            vec![BlockEvent::Start {
                token: "t".to_string()
            }]
        );
    }

    #[test]
    fn alt_screen_filter_drops_btop_frames_and_handles_split_chunks() {
        let mut filter = AltScreenFilter::default();
        let s1 = filter.push("starting\r\n\x1b[?10");
        assert_eq!(s1.main, "starting\r\n");
        assert!(!s1.used_alt);

        let s2 = filter.push("49hbtop frame 1\x1b[?104");
        assert!(s2.main.is_empty());
        assert!(s2.used_alt);
        assert!(s2.alt.contains("btop frame 1"));

        let s3 = filter.push("9ldone\r\n");
        assert_eq!(s3.main, "done\r\n");
        assert!(s3.used_alt);

        filter.reset();
        let s4 = filter.push("\x1b[?1049hONLY_ALT\x1b[?1049l");
        assert!(s4.main.is_empty());
        assert!(s4.used_alt);
    }

    #[test]
    fn normalizes_1047_alt_screen_sequences() {
        let input = b"a\x1b[?1047hb\x1b[?1047lc";
        assert_eq!(
            normalize_vt_sequences(input).as_ref(),
            b"a\x1b[?47hb\x1b[?47lc"
        );
        assert!(matches!(normalize_vt_sequences(b"plain"), Cow::Borrowed(_)));
    }
}
