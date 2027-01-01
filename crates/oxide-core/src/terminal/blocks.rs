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

/// How many bytes of a CSI body are buffered while waiting for the sequence to complete. A
/// sequence whose body grows past this is malformed (or not one this module rewrites) and is
/// emitted verbatim instead of being held, so a malformed stream never buffers unboundedly.
const MAX_CSI_BODY_BYTES: usize = 64;

/// Stateful stream normalizer for the VT sequences [`normalize_vt_sequences`] rewrites. It
/// buffers an incomplete trailing ESC/CSI prefix across [`Self::push`] calls, so a stream split at
/// arbitrary boundaries normalizes to the same bytes as a one-shot feed.
#[derive(Debug, Default)]
pub struct VtSequenceNormalizer {
    pending: Vec<u8>,
}

impl VtSequenceNormalizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops any buffered incomplete sequence.
    pub fn reset(&mut self) {
        self.pending.clear();
    }

    /// Ends the stream: emits whatever incomplete sequence is still buffered, verbatim.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    /// Normalizes `bytes`, returning the bytes that are safe to emit now. Incomplete trailing
    /// sequences are buffered until a later [`Self::push`] completes them or [`Self::finish`]
    /// flushes them.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        // Fast path: nothing buffered and no escape to rewrite, so the input goes out verbatim.
        if self.pending.is_empty() && memchr::memchr(0x1b, bytes).is_none() {
            return bytes.to_vec();
        }
        self.pending.extend_from_slice(bytes);
        let mut out: Vec<u8> = Vec::new();
        let mut cursor = 0;
        while cursor < self.pending.len() {
            let Some(rel) = memchr::memchr(0x1b, &self.pending[cursor..]) else {
                out.extend_from_slice(&self.pending[cursor..]);
                cursor = self.pending.len();
                break;
            };
            let esc = cursor + rel;
            // Plain text before the escape is emitted right away; only the sequence is held.
            out.extend_from_slice(&self.pending[cursor..esc]);
            cursor = esc;
            let rest = &self.pending[esc..];
            if rest.len() == 1 {
                // A bare ESC at the end of the stream: wait for the byte that follows.
                break;
            }
            if rest[1] == 0x1b {
                // Adjacent ESCs (ESC ESC [ ...): emit only the first ESC, so the next iteration
                // parses the second one as the start of a sequence instead of swallowing it.
                out.push(0x1b);
                cursor += 1;
                continue;
            }
            if rest[1] != b'[' {
                // Any other two-byte escape (ESC 7, ESC c, ESC ] ...): passed through untouched.
                out.extend_from_slice(&rest[..2]);
                cursor += 2;
                continue;
            }
            // CSI: scan the body for the final byte (0x40..=0x7E), bounded by the pending cap.
            let body = &rest[2..];
            let scan_len = body.len().min(MAX_CSI_BODY_BYTES);
            let mut final_rel = None;
            let mut invalid = false;
            for (i, &b) in body[..scan_len].iter().enumerate() {
                if (0x20..=0x3F).contains(&b) {
                    continue;
                }
                if (0x40..=0x7E).contains(&b) {
                    final_rel = Some(i);
                    break;
                }
                invalid = true;
                break;
            }
            match final_rel {
                Some(rel_final) => {
                    let body_end = esc + 2 + rel_final;
                    let final_byte = self.pending[body_end];
                    emit_csi(&mut out, &self.pending[esc + 2..body_end], final_byte);
                    cursor = body_end + 1;
                }
                None if invalid || body.len() >= MAX_CSI_BODY_BYTES => {
                    // Malformed or oversized: emit the ESC and let the rest be re-scanned as text.
                    out.push(0x1b);
                    cursor = esc + 1;
                }
                // Incomplete at the chunk boundary: wait for more bytes.
                None => break,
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

/// Emits one complete CSI sequence (`ESC [ body final_byte`), applying the rewrites.
fn emit_csi(out: &mut Vec<u8>, body: &[u8], final_byte: u8) {
    match final_byte {
        b'h' | b'l' if body == b"?1047" => {
            out.extend_from_slice(b"\x1b[?47");
            out.push(final_byte);
        }
        b's' if body.is_empty() => out.extend_from_slice(b"\x1b7"),
        b'u' if body.is_empty() => out.extend_from_slice(b"\x1b8"),
        b'm' if !body.starts_with(b"?") && body.contains(&b':') => {
            out.extend_from_slice(b"\x1b[");
            out.extend(rewrite_colon_sgr(body));
            out.push(final_byte);
        }
        _ => {
            out.extend_from_slice(b"\x1b[");
            out.extend_from_slice(body);
            out.push(final_byte);
        }
    }
}

/// Rewrites the `:`-separated subparameters of an SGR body to the `;`-separated form.
fn rewrite_colon_sgr(body: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(body.len());
    for (i, param) in body.split(|&b| b == b';').enumerate() {
        if i > 0 {
            out.push(b';');
        }
        push_rewritten_sgr_param(&mut out, param);
    }
    out
}

/// Appends one SGR parameter, rewriting its colon subparameters where a rule exists.
fn push_rewritten_sgr_param(out: &mut Vec<u8>, param: &[u8]) {
    if !param.contains(&b':') {
        out.extend_from_slice(param);
        return;
    }
    let subs: Vec<&[u8]> = param.split(|&b| b == b':').collect();
    let head = subs[0];
    let Some(second) = subs.get(1).copied() else {
        out.extend_from_slice(param);
        return;
    };
    if head == b"38" || head == b"48" {
        if second == b"5" && subs.len() == 3 {
            // 38:5:idx / 48:5:idx -> 38;5;idx / 48;5;idx
            out.extend_from_slice(head);
            out.extend_from_slice(b";5;");
            out.extend_from_slice(subs[2]);
            return;
        }
        if second == b"2" && (subs.len() == 5 || subs.len() == 6) {
            // 38:2:R:G:B / 38:2:[cs]:R:G:B -> 38;2;R;G;B (the colorspace subparameter is dropped).
            let rgb = if subs.len() == 6 {
                &subs[3..]
            } else {
                &subs[2..]
            };
            out.extend_from_slice(head);
            out.extend_from_slice(b";2;");
            for (i, part) in rgb.iter().enumerate() {
                if i > 0 {
                    out.push(b';');
                }
                out.extend_from_slice(part);
            }
            return;
        }
    } else if head == b"4" {
        if second == b"0" {
            // 4:0 -> 24 (underline off).
            out.extend_from_slice(b"24");
            return;
        }
        if second.len() == 1 && matches!(second[0], b'1'..=b'5') {
            // 4:1 .. 4:5 -> 4 (underline).
            out.push(b'4');
            return;
        }
    }
    out.extend_from_slice(param);
}

/// Normalizes VT sequences that `vt100` does not handle directly (see [`VtSequenceNormalizer`]):
/// - `\x1b[?1047h` / `\x1b[?1047l` -> `\x1b[?47h` / `\x1b[?47l` (alternate-screen mode 1047)
/// - `\x1b[s` / `\x1b[u` -> `\x1b7` / `\x1b8` (ANSI cursor save/restore, without touching Kitty
///   keyboard protocol sequences `\x1b[?u`, `\x1b[>u`, `\x1b[<u`, `\x1b[=u` or parameterized
///   `DECSLRM` `\x1b[Pl;Pr s`)
/// - ISO-8613-6 colon SGR subparameters (`38:2:...`, `38:5:...`, `48:2:...`, `48:5:...`, `4:...`)
///   are rewritten to the semicolon form `vt100` understands.
///
/// Convenience wrapper for a one-shot feed; returns the input borrowed when nothing changed.
pub fn normalize_vt_sequences(bytes: &[u8]) -> Cow<'_, [u8]> {
    // Only an ESC can start a rewritten sequence, so an input without one is unchanged.
    if memchr::memchr(0x1b, bytes).is_none() {
        return Cow::Borrowed(bytes);
    }
    let mut normalizer = VtSequenceNormalizer::default();
    let mut out = normalizer.push(bytes);
    out.extend_from_slice(&normalizer.finish());
    if out.as_slice() == bytes {
        Cow::Borrowed(bytes)
    } else {
        Cow::Owned(out)
    }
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

    /// Feeds `input` through a fresh normalizer in `chunk`-sized pieces, then finishes.
    fn stream_all(input: &[u8], chunk: usize) -> Vec<u8> {
        let mut normalizer = VtSequenceNormalizer::default();
        let mut out = Vec::new();
        for part in input.chunks(chunk.max(1)) {
            out.extend_from_slice(&normalizer.push(part));
        }
        out.extend_from_slice(&normalizer.finish());
        out
    }

    /// Asserts that `input` normalizes to `expected` one byte at a time, in one shot, and at every
    /// two-way split, so no chunk boundary changes the result.
    fn assert_stable_across_splits(input: &[u8], expected: &[u8]) {
        assert_eq!(stream_all(input, 1), expected, "one byte at a time");
        assert_eq!(stream_all(input, input.len()), expected, "one shot");
        for split in 0..=input.len() {
            let mut normalizer = VtSequenceNormalizer::default();
            let mut out = normalizer.push(&input[..split]);
            out.extend_from_slice(&normalizer.push(&input[split..]));
            out.extend_from_slice(&normalizer.finish());
            assert_eq!(
                out,
                expected,
                "split at {split} of {:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn normalizer_rewrites_cursor_and_alt_screen_under_any_split() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"a\x1b[?1047hb\x1b[?1047lc", b"a\x1b[?47hb\x1b[?47lc"),
            (b"\x1b[shello\x1b[u", b"\x1b7hello\x1b8"),
            (b"\x1b[?1047l", b"\x1b[?47l"),
            (
                b"x\x1b[sy\x1b[u\x1b[?1047hz\x1b[?1047lw",
                b"x\x1b7y\x1b8\x1b[?47hz\x1b[?47lw",
            ),
        ];
        for (input, expected) in cases {
            assert_stable_across_splits(input, expected);
        }
    }

    #[test]
    fn normalizer_parses_the_second_escape_of_an_adjacent_pair() {
        // ESC ESC [ ...: the first ESC passes through and the second starts a rewritten sequence.
        assert_stable_across_splits(b"\x1b\x1b[?1047h", b"\x1b\x1b[?47h");
        assert_stable_across_splits(b"\x1b\x1b[38:2::10:20:30m", b"\x1b\x1b[38;2;10;20;30m");
    }

    #[test]
    fn normalizer_leaves_kitty_decsfrm_plain_sgr_and_osc_untouched() {
        let input =
            b"\x1b[?u\x1b[>1u\x1b[<1u\x1b[=1;1u\x1b[2;10s\x1b[31mred\x1b[m\x1b]633;Oxide;t\x07\x1b";
        assert_stable_across_splits(input, input);
    }

    #[test]
    fn normalizer_expands_iso_8613_6_colon_sgr_under_any_split() {
        let cases: &[(&[u8], &[u8])] = &[
            // Truecolor: with and without an (empty or numeric) colorspace subparameter.
            (b"\x1b[38:2:10:20:30m", b"\x1b[38;2;10;20;30m"),
            (b"\x1b[38:2::10:20:30m", b"\x1b[38;2;10;20;30m"),
            (b"\x1b[38:2:3:10:20:30m", b"\x1b[38;2;10;20;30m"),
            (b"\x1b[48:2:10:20:30m", b"\x1b[48;2;10;20;30m"),
            (b"\x1b[48:2::10:20:30m", b"\x1b[48;2;10;20;30m"),
            // 256-color.
            (b"\x1b[38:5:9m", b"\x1b[38;5;9m"),
            (b"\x1b[48:5:200m", b"\x1b[48;5;200m"),
            // Underline subparameters.
            (b"\x1b[4:1m", b"\x1b[4m"),
            (b"\x1b[4:2m", b"\x1b[4m"),
            (b"\x1b[4:3m", b"\x1b[4m"),
            (b"\x1b[4:4m", b"\x1b[4m"),
            (b"\x1b[4:5m", b"\x1b[4m"),
            (b"\x1b[4:0m", b"\x1b[24m"),
            // Combined parameters.
            (
                b"\x1b[1;38:2::255:100:50;4:3m",
                b"\x1b[1;38;2;255;100;50;4m",
            ),
            (
                b"\x1b[38:5:9;48:2::10:20:30;4:0m",
                b"\x1b[38;5;9;48;2;10;20;30;24m",
            ),
            // Colon forms with no rule are left alone.
            (b"\x1b[3:3m", b"\x1b[3:3m"),
            (b"\x1b[38:3:1:2:3m", b"\x1b[38:3:1:2:3m"),
            (b"\x1b[4:6m", b"\x1b[4:6m"),
            (b"\x1b[38:2:10:20m", b"\x1b[38:2:10:20m"),
        ];
        for (input, expected) in cases {
            assert_stable_across_splits(input, expected);
        }
    }

    #[test]
    fn normalizer_gives_up_on_an_oversized_incomplete_csi() {
        let mut normalizer = VtSequenceNormalizer::default();
        assert!(normalizer.push(b"\x1b[").is_empty());
        let mut emitted = Vec::new();
        for _ in 0..MAX_CSI_BODY_BYTES + 2 {
            emitted.extend_from_slice(&normalizer.push(b"1"));
        }
        // Once the sequence is oversized nothing is held back: everything fed is emitted verbatim.
        let mut expected = vec![0x1b, b'['];
        expected.extend(std::iter::repeat_n(b'1', MAX_CSI_BODY_BYTES + 2));
        assert_eq!(emitted, expected);
        assert!(normalizer.finish().is_empty());
    }

    #[test]
    fn normalizer_finish_flushes_and_reset_discards_a_buffered_prefix() {
        let mut normalizer = VtSequenceNormalizer::default();
        assert_eq!(normalizer.push(b"a\x1b["), b"a".to_vec());
        assert_eq!(normalizer.finish(), b"\x1b[".to_vec());

        normalizer.push(b"\x1b");
        normalizer.reset();
        assert!(normalizer.finish().is_empty());
        assert_eq!(normalizer.push(b"b"), b"b".to_vec());
    }

    #[test]
    fn wrapper_matches_the_streaming_normalizer() {
        let input = b"a\x1b[?1047hb\x1b[1;38:2::255:100:50;4:3mc\x1b[s\x1b[u";
        let expected = b"a\x1b[?47hb\x1b[1;38;2;255;100;50;4mc\x1b7\x1b8";
        assert_eq!(normalize_vt_sequences(input).as_ref(), expected);
        assert_eq!(stream_all(input, 1), expected);
        assert!(matches!(normalize_vt_sequences(b"plain"), Cow::Borrowed(_)));
    }
}
