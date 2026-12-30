//! OSC 633 Command block parser and alternate-screen output filter.

use std::borrow::Cow;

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
    CondaEnv(Option<String>),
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
            } else if parts.first() == Some(&"conda") {
                let name = if parts.len() > 1 {
                    parts[1..].join(";")
                } else {
                    String::new()
                };
                let trimmed = name.trim();
                events.push(BlockEvent::CondaEnv(
                    (!trimmed.is_empty()).then(|| trimmed.to_string()),
                ));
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

const DEC_PRIVATE_PREFIX: &str = "\x1b[?";
const MAX_DECSET_BODY_LEN: usize = 64;

fn is_alt_screen_mode(param: &str) -> bool {
    matches!(param, "1049" | "1047" | "47")
}

/// Returns how many trailing bytes (0, 1, or 2) are a prefix of `DEC_PRIVATE_PREFIX`.
fn trailing_dec_prefix_len(text: &str) -> usize {
    if text.ends_with("\x1b[") {
        2
    } else if text.ends_with('\x1b') {
        1
    } else {
        0
    }
}

/// Splits command block output into normal-screen (`main`) and alternate-screen (`alt`) segments
/// across arbitrary chunk boundaries so TUI frames like `btop` do not pollute block scrollback.
/// Parses both standalone and combined DECSET/DECRST private-mode sequences (e.g.
/// `CSI ? 1049 ; 2004 h`), routing alternate-screen transitions while preserving other modes on
/// whichever screen is active at each parameter's position.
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

    fn push_active(&self, out: &mut AltScreenSplit, text: &str) {
        if self.in_alt {
            out.alt.push_str(text);
        } else {
            out.main.push_str(text);
        }
    }

    pub fn push(&mut self, text: &str) -> AltScreenSplit {
        let mut out = AltScreenSplit {
            used_alt: self.used_alt,
            ..Default::default()
        };

        if self.pending.is_empty() && !text.contains(DEC_PRIVATE_PREFIX) {
            let keep = trailing_dec_prefix_len(text);
            let cut = text.len() - keep;
            if cut > 0 {
                self.push_active(&mut out, &text[..cut]);
            }
            if keep > 0 {
                self.pending.push_str(&text[cut..]);
            }
            return out;
        }

        self.pending.push_str(text);

        let mut cursor = 0;
        while cursor < self.pending.len() {
            let rest = &self.pending[cursor..];
            let Some(rel_pos) = rest.find(DEC_PRIVATE_PREFIX) else {
                let keep = trailing_dec_prefix_len(rest);
                let cut = rest.len() - keep;
                if cut > 0 {
                    self.push_active(&mut out, &rest[..cut]);
                }
                cursor += cut;
                break;
            };

            if rel_pos > 0 {
                self.push_active(&mut out, &rest[..rel_pos]);
                cursor += rel_pos;
            }

            let body = &self.pending[cursor + DEC_PRIVATE_PREFIX.len()..];
            let scan_limit = body.len().min(MAX_DECSET_BODY_LEN);
            let mut end_idx = None;
            let mut invalid = false;
            for (i, &b) in body.as_bytes()[..scan_limit].iter().enumerate() {
                if b.is_ascii_digit() || b == b';' {
                    continue;
                }
                if b == b'h' || b == b'l' {
                    end_idx = Some((i, b as char));
                } else {
                    invalid = true;
                }
                break;
            }

            if let Some((params_len, final_ch)) = end_idx {
                let seq_len = DEC_PRIVATE_PREFIX.len() + params_len + 1;
                let params_str = &body[..params_len];
                if params_str.split(';').any(is_alt_screen_mode) {
                    let entering = final_ch == 'h';
                    for param in params_str.split(';') {
                        if param.is_empty() {
                            continue;
                        }
                        if is_alt_screen_mode(param) {
                            out.alt.push_str(DEC_PRIVATE_PREFIX);
                            out.alt.push_str(param);
                            out.alt.push(final_ch);
                            self.in_alt = entering;
                            if entering {
                                self.used_alt = true;
                                out.used_alt = true;
                            }
                        } else {
                            let target = if self.in_alt {
                                &mut out.alt
                            } else {
                                &mut out.main
                            };
                            target.push_str(DEC_PRIVATE_PREFIX);
                            target.push_str(param);
                            target.push(final_ch);
                        }
                    }
                } else {
                    self.push_active(&mut out, &self.pending[cursor..cursor + seq_len]);
                }
                cursor += seq_len;
            } else if invalid || body.len() >= MAX_DECSET_BODY_LEN {
                // Not a valid DECSET/DECRST (or excessively long): emit prefix verbatim and continue.
                self.push_active(&mut out, DEC_PRIVATE_PREFIX);
                cursor += DEC_PRIVATE_PREFIX.len();
            } else {
                // Incomplete sequence at chunk boundary: wait for more bytes.
                break;
            }
        }

        if cursor >= self.pending.len() {
            self.pending.clear();
            if self.pending.capacity() > 64 * 1024 {
                self.pending.shrink_to_fit();
            }
        } else if cursor > 0 {
            self.pending.drain(..cursor);
        }

        out
    }
}

/// Normalizes VT sequences that `vt100` does not handle directly:
/// - `\x1b[?1047h` / `\x1b[?1047l` -> `\x1b[?47h` / `\x1b[?47l` (alternate-screen mode 1047)
/// - `\x1b[s` / `\x1b[u` -> `\x1b7` / `\x1b8` (ANSI cursor save/restore, without touching Kitty
///   keyboard protocol sequences `\x1b[?u`, `\x1b[>u`, `\x1b[<u`, `\x1b[=u` or parameterized
///   `DECSLRM` `\x1b[Pl;Pr s`).
pub fn normalize_vt_sequences(bytes: &[u8]) -> Cow<'_, [u8]> {
    const REPLACEMENTS: [(&[u8], &[u8]); 4] = [
        (b"\x1b[?1047h", b"\x1b[?47h"),
        (b"\x1b[?1047l", b"\x1b[?47l"),
        (b"\x1b[s", b"\x1b7"),
        (b"\x1b[u", b"\x1b8"),
    ];

    // Every target starts with ESC, so the scan only ever looks at ESC offsets.
    let mut out: Vec<u8> = Vec::new();
    let mut copied = 0;
    let mut rewritten = false;
    for pos in memchr::memchr_iter(0x1b, bytes) {
        let Some((from, to)) = REPLACEMENTS
            .iter()
            .find(|(target, _)| bytes[pos..].starts_with(target))
        else {
            continue;
        };
        if !rewritten {
            out.reserve(bytes.len());
            rewritten = true;
        }
        out.extend_from_slice(&bytes[copied..pos]);
        out.extend_from_slice(to);
        copied = pos + from.len();
    }

    if !rewritten {
        return Cow::Borrowed(bytes);
    }
    out.extend_from_slice(&bytes[copied..]);
    Cow::Owned(out)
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
    fn alt_screen_filter_routes_combined_decset_and_decrst_preserving_other_modes() {
        let mut filter = AltScreenFilter::default();

        // Enter alt screen combined with bracketed paste: 1049 enters alt, 2004 stays on alt.
        let s1 = filter.push("before\x1b[?1049;2004hinside\x1b[?25;1049lafter");
        assert_eq!(s1.main, "beforeafter");
        assert_eq!(s1.alt, "\x1b[?1049h\x1b[?2004hinside\x1b[?25l\x1b[?1049l");
        assert!(s1.used_alt);

        // Mode before 1049h goes to main; mode after 1049l goes to main.
        filter.reset();
        let s2 = filter.push("\x1b[?2004;1049hALT\x1b[?1049;2004lMAIN");
        assert_eq!(s2.main, "\x1b[?2004h\x1b[?2004lMAIN");
        assert_eq!(s2.alt, "\x1b[?1049hALT\x1b[?1049l");
        assert!(s2.used_alt);

        // Non-alt combined sequence passes through unchanged on active screen.
        filter.reset();
        let s3 = filter.push("\x1b[?25;2004lhello");
        assert_eq!(s3.main, "\x1b[?25;2004lhello");
        assert!(s3.alt.is_empty());
        assert!(!s3.used_alt);

        // Combined sequence split across chunks.
        filter.reset();
        let c1 = filter.push("pre\x1b[?25;10");
        assert_eq!(c1.main, "pre");
        assert!(c1.alt.is_empty());
        let c2 = filter.push("47;2004hTUI\x1b[?104");
        assert_eq!(c2.main, "\x1b[?25h");
        assert_eq!(c2.alt, "\x1b[?1047h\x1b[?2004hTUI");
        assert!(c2.used_alt);
        let c3 = filter.push("7;25lpost");
        assert_eq!(c3.main, "\x1b[?25lpost");
        assert_eq!(c3.alt, "\x1b[?1047l");
    }

    #[test]
    fn alt_screen_filter_does_not_stall_on_unterminated_private_csi() {
        let mut filter = AltScreenFilter::default();
        let garbage = format!("\x1b[?{}", "1".repeat(80));
        let s = filter.push(&format!("{garbage}ok"));
        assert_eq!(s.main, format!("{garbage}ok"));
        assert!(s.alt.is_empty());
        assert!(!s.used_alt);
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

    #[test]
    fn borrows_when_no_target_sequence_is_present() {
        assert!(matches!(normalize_vt_sequences(b""), Cow::Borrowed(_)));
        assert!(matches!(normalize_vt_sequences(b"plain"), Cow::Borrowed(_)));
        // Other escapes, Kitty protocol sequences, a parameterized DECSLRM and a bare ESC borrow.
        assert!(matches!(
            normalize_vt_sequences(b"\x1b[31mred\x1b[m\x1b[?u\x1b[?1047\x1b[1;2s\x1b"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn replaces_every_occurrence_around_untouched_spans() {
        let span = "x".repeat(4096);
        let input = format!("\x1b[s{span}\x1b[u\x1b[?1047h{span}\x1b[?1047l{span}\x1b[u");
        let expected = format!("\x1b7{span}\x1b8\x1b[?47h{span}\x1b[?47l{span}\x1b8");
        assert_eq!(
            normalize_vt_sequences(input.as_bytes()).as_ref(),
            expected.as_bytes()
        );
    }

    #[test]
    fn keeps_a_trailing_bare_escape() {
        assert_eq!(
            normalize_vt_sequences(b"\x1b[shello\x1b").as_ref(),
            b"\x1b7hello\x1b"
        );
        // A partial target at the end is left alone, but the rewrite still happens for the rest.
        assert_eq!(
            normalize_vt_sequences(b"\x1b[u\x1b[s").as_ref(),
            b"\x1b8\x1b7"
        );
    }

    #[test]
    fn normalizes_ansi_cursor_save_restore_without_touching_kitty_or_margins() {
        let input = b"\x1b[shello\x1b[u\x1b[?u\x1b[>1u\x1b[<1u\x1b[=1;1u\x1b[2;10s";
        assert_eq!(
            normalize_vt_sequences(input).as_ref(),
            b"\x1b7hello\x1b8\x1b[?u\x1b[>1u\x1b[<1u\x1b[=1;1u\x1b[2;10s"
        );
        assert!(matches!(
            normalize_vt_sequences(b"\x1b[?u\x1b[>1u\x1b[<1u\x1b[=1;1u"),
            Cow::Borrowed(_)
        ));
    }
}
