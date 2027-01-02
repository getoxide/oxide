//! What the screen parsers hear beyond text: terminal queries and their replies, the keyboard
//! protocol stacks, status reports, clipboard writes and links.

use oxide_core::pull_request_link;

use crate::grid_element::Osc8Tracker;
use crate::status::{self, Report};

/// How much of a window title is kept: a program may print one of any length (ADR-0016).
const WINDOW_TITLE_LIMIT: usize = 1024;
/// The most hidden links kept between two scans.
const MAX_PENDING_LINKS: usize = 64;

/// The colours a program is told when it asks for the Terminal's foreground and background.
#[derive(Debug, Clone, Copy)]
pub struct TerminalColors {
    pub fg: (u8, u8, u8),
    pub bg: (u8, u8, u8),
}

pub(crate) const OSC52_MAX_DECODED_BYTES: usize = 1024 * 1024;
const OSC52_MAX_BASE64_BYTES: usize = (OSC52_MAX_DECODED_BYTES / 3 + 1) * 4;

/// Decodes a write-only OSC 52 base64 payload, enforcing UTF-8 and a 1 MiB decoded size cap.
pub(crate) fn decode_osc52_clipboard(data: &[u8]) -> Option<String> {
    use base64::Engine as _;
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

    if data.len() > OSC52_MAX_BASE64_BYTES {
        return None;
    }
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let decoded = ENGINE.decode(data).ok()?;
    if decoded.len() > OSC52_MAX_DECODED_BYTES {
        return None;
    }
    String::from_utf8(decoded).ok()
}

/// Kitty keyboard protocol flag 1: disambiguate escape codes (e.g. `Esc` -> `CSI 27 u`).
pub const KITTY_DISAMBIGUATE: u8 = 0b00001;
/// Bitmask of Kitty keyboard protocol flags implemented by Oxide.
const KITTY_SUPPORTED_FLAGS: u8 = KITTY_DISAMBIGUATE;
/// Upper bound on each screen's Kitty keyboard stack so a misbehaving program cannot grow it
/// unboundedly.
pub(super) const KITTY_STACK_LIMIT: usize = 32;

/// Separate Kitty keyboard progressive-enhancement stacks for the main and alternate screens.
#[derive(Default)]
pub struct KittyKeyboardStack {
    pub(super) main: Vec<u8>,
    pub(super) alt: Vec<u8>,
}

impl KittyKeyboardStack {
    fn stack(&self, alt_screen: bool) -> &Vec<u8> {
        if alt_screen { &self.alt } else { &self.main }
    }

    fn stack_mut(&mut self, alt_screen: bool) -> &mut Vec<u8> {
        if alt_screen {
            &mut self.alt
        } else {
            &mut self.main
        }
    }

    pub fn flags(&self, alt_screen: bool) -> u8 {
        self.stack(alt_screen).last().copied().unwrap_or(0)
    }

    pub(super) fn any_active(&self) -> bool {
        !self.main.is_empty() || !self.alt.is_empty()
    }

    fn push(&mut self, alt_screen: bool, flags: u16) {
        let masked = (flags as u8) & KITTY_SUPPORTED_FLAGS;
        let stack = self.stack_mut(alt_screen);
        if stack.len() >= KITTY_STACK_LIMIT {
            stack.remove(0);
        }
        stack.push(masked);
    }

    fn pop(&mut self, alt_screen: bool, count: u16) {
        let n = usize::from(count.max(1));
        let stack = self.stack_mut(alt_screen);
        let new_len = stack.len().saturating_sub(n);
        stack.truncate(new_len);
    }

    fn set(&mut self, alt_screen: bool, flags: u16, mode: u16) {
        let masked = (flags as u8) & KITTY_SUPPORTED_FLAGS;
        let effective_mode = if mode == 0 { 1 } else { mode };
        let current = self.flags(alt_screen);
        let next = match effective_mode {
            1 => masked,
            2 => current | masked,
            3 => current & !masked,
            _ => return,
        };
        let stack = self.stack_mut(alt_screen);
        if let Some(top) = stack.last_mut() {
            *top = next;
        } else {
            stack.push(next);
        }
    }

    pub(super) fn clear(&mut self) {
        self.main.clear();
        self.alt.clear();
    }

    pub(super) fn clear_alt(&mut self) {
        self.alt.clear();
    }

    fn clear_screen(&mut self, alt_screen: bool) {
        self.stack_mut(alt_screen).clear();
    }
}

#[derive(Default)]
pub struct TerminalQueryHandler {
    pub(super) replies: Vec<u8>,
    pub(super) sync_output: bool,
    pub(crate) sync_screen: Option<vt100::Screen>,
    pub(crate) sync_revision: u64,
    pub(super) sync_output_bytes: usize,
    /// Streaming normalizer for the VT sequences `vt100` does not handle. It holds an incomplete
    /// trailing sequence across reads, so a stream split at any boundary normalizes like a whole
    /// one. Replaced whenever the parser is.
    vt_normalizer: oxide_core::VtSequenceNormalizer,
    /// Whether a `?2026l` ended a synchronized frame during the most recent process call, even
    /// when a `?2026h` opened a new frame in the same chunk. Taken by each feed.
    completed_sync_frame: bool,
    pub focus_reporting: bool,
    pub kitty_keyboard: KittyKeyboardStack,
    fg_rgb: (u8, u8, u8),
    bg_rgb: (u8, u8, u8),
    pub(super) window_title: Option<String>,
    /// OSC 7501 reports not yet taken by the view.
    pub(super) reports: Vec<Report>,
    /// Decoded write-only OSC 52 clipboard payload not yet applied by the view.
    pub(super) pending_clipboard: Option<String>,
    pub(crate) osc8: Osc8Tracker,
    /// Links to pull requests that clickable text hides, not yet taken by the view.
    pub(super) pull_request_links: Vec<String>,
    /// Rows of the main screen a full scrollback has dropped, so they are still counted.
    pub(super) dropped_rows: usize,
    erase_scan: EraseScan,
    erases: u64,
    /// The erases in the frame a synchronized update holds on screen.
    erases_before_sync: u64,
}

impl TerminalQueryHandler {
    /// How many times the program had erased the whole display in what is on screen.
    pub(crate) fn shown_erases(&self) -> u64 {
        if self.sync_screen.is_some() {
            self.erases_before_sync
        } else {
            self.erases
        }
    }
}

/// Finds `CSI 2 J` and the full reset in the output, which the parser does not tell of. A
/// sequence may be split across two reads.
#[derive(Default)]
struct EraseScan {
    state: EraseState,
}

#[derive(Clone, Copy, Default)]
enum EraseState {
    #[default]
    Text,
    Escape,
    /// In `CSI`, with whether its parameters can still be `2` or `?2`, and whether the `2` is in.
    Csi {
        matches: bool,
        two: bool,
    },
}

impl EraseScan {
    /// The number of erases that end in `bytes`.
    fn count(&mut self, bytes: &[u8]) -> u64 {
        let mut erases = 0;
        let mut index = 0;
        while index < bytes.len() {
            if matches!(self.state, EraseState::Text) {
                // Most output has no escape at all.
                let Some(at) = bytes[index..].iter().position(|&byte| byte == 0x1b) else {
                    break;
                };
                index += at;
            }
            let byte = bytes[index];
            index += 1;
            self.state = match (self.state, byte) {
                (_, 0x1b) => EraseState::Escape,
                (EraseState::Escape, b'[') => EraseState::Csi {
                    matches: true,
                    two: false,
                },
                (EraseState::Escape, b'c') => {
                    erases += 1;
                    EraseState::Text
                }
                (EraseState::Csi { matches, two }, 0x20..=0x3f) => EraseState::Csi {
                    matches: matches && !two && matches!(byte, b'2' | b'?'),
                    two: two || byte == b'2',
                },
                (EraseState::Csi { matches, two }, b'J') => {
                    erases += u64::from(matches && two);
                    EraseState::Text
                }
                _ => EraseState::Text,
            };
        }
        erases
    }
}

impl vt100::Callbacks for TerminalQueryHandler {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let title = &title[..title.len().min(WINDOW_TITLE_LIMIT)];
        self.window_title = Some(String::from_utf8_lossy(title).into_owned());
    }

    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        if let Some(text) = decode_osc52_clipboard(data) {
            self.pending_clipboard = Some(text);
        }
    }

    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        if i2.is_some() {
            return;
        }
        match (i1, c) {
            (None, 'n') => match params.first().and_then(|p| p.first().copied()) {
                Some(5) => self.replies.extend_from_slice(b"\x1b[0n"),
                Some(6) => {
                    let (row, col) = screen.cursor_position();
                    self.replies.extend_from_slice(
                        format!("\x1b[{};{}R", row.saturating_add(1), col.saturating_add(1))
                            .as_bytes(),
                    );
                }
                _ => {}
            },
            (None, 'c') => {
                if matches!(
                    params.first().and_then(|p| p.first().copied()),
                    None | Some(0)
                ) {
                    self.replies.extend_from_slice(b"\x1b[?62;22c");
                }
            }
            (Some(b'>'), 'c') => {
                if matches!(
                    params.first().and_then(|p| p.first().copied()),
                    None | Some(0)
                ) {
                    self.replies.extend_from_slice(b"\x1b[>0;10;1c");
                }
            }
            (Some(b'?'), 'h') | (Some(b'?'), 'l') => {
                let enable = c == 'h';
                for p in params {
                    match p.first().copied() {
                        Some(2026) => {
                            if enable && !self.sync_output {
                                self.sync_screen = Some(screen.clone());
                                self.sync_output_bytes = 0;
                            } else if !enable && self.sync_output {
                                // A `?2026l` ends the frame even when a `?2026h` in the same
                                // chunk opens a new one: the completed frame was drawn.
                                self.completed_sync_frame = true;
                                self.sync_screen = None;
                                self.sync_revision = self.sync_revision.wrapping_add(1);
                                self.sync_output_bytes = 0;
                            }
                            self.sync_output = enable;
                        }
                        Some(1004) => self.focus_reporting = enable,
                        _ => {}
                    }
                }
            }
            (Some(b'?'), 'u') if !cfg!(windows) => {
                if params.is_empty() || (params.len() == 1 && params[0].first().copied() == Some(0))
                {
                    let flags = self.kitty_keyboard.flags(screen.alternate_screen());
                    self.replies
                        .extend_from_slice(format!("\x1b[?{flags}u").as_bytes());
                }
            }
            (Some(b'>'), 'u') if !cfg!(windows) => {
                let flags = params.first().and_then(|p| p.first().copied()).unwrap_or(0);
                self.kitty_keyboard.push(screen.alternate_screen(), flags);
            }
            (Some(b'<'), 'u') if !cfg!(windows) => {
                let count = params.first().and_then(|p| p.first().copied()).unwrap_or(1);
                self.kitty_keyboard.pop(screen.alternate_screen(), count);
            }
            (Some(b'='), 'u') if !cfg!(windows) => {
                let flags = params.first().and_then(|p| p.first().copied()).unwrap_or(0);
                let mode = params.get(1).and_then(|p| p.first().copied()).unwrap_or(1);
                self.kitty_keyboard
                    .set(screen.alternate_screen(), flags, mode);
            }
            (Some(b'!'), 'p') => {
                self.kitty_keyboard.clear_screen(screen.alternate_screen());
            }
            _ => {}
        }
    }

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        match params {
            // A title holding `;` arrives split into parameters.
            [b"0" | b"2", title @ ..] if title.len() > 1 => {
                self.set_window_title(screen, &title.join(&b';'));
            }
            [b"10", b"?"] => {
                let (r, g, b) = self.fg_rgb;
                self.replies.extend_from_slice(
                    format!(
                        "\x1b]10;rgb:{:04x}/{:04x}/{:04x}\x1b\\",
                        u16::from(r) * 0x0101,
                        u16::from(g) * 0x0101,
                        u16::from(b) * 0x0101
                    )
                    .as_bytes(),
                );
            }
            [b"11", b"?"] => {
                let (r, g, b) = self.bg_rgb;
                self.replies.extend_from_slice(
                    format!(
                        "\x1b]11;rgb:{:04x}/{:04x}/{:04x}\x1b\\",
                        u16::from(r) * 0x0101,
                        u16::from(g) * 0x0101,
                        u16::from(b) * 0x0101
                    )
                    .as_bytes(),
                );
            }
            [b"7501", b"?"] => self.replies.extend_from_slice(status::QUERY_REPLY),
            [b"7501", body] => self.reports.extend(Report::parse(body)),
            [b"8", ..] => {
                if let [_, _, url @ ..] = params
                    && self.pull_request_links.len() < MAX_PENDING_LINKS
                    && let Some(link) =
                        pull_request_link(&String::from_utf8_lossy(&url.join(&b';')))
                {
                    self.pull_request_links.push(link);
                }
                self.osc8.handle_osc8(screen, params);
            }
            _ => {}
        }
    }

    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate_screen: bool) {
        self.osc8.on_scroll(alternate_screen);
        if !alternate_screen {
            self.dropped_rows = self.dropped_rows.saturating_add(1);
        }
    }
}

/// A synchronized frame is released once this many bytes have been parsed, so a stalled program
/// cannot hold the previous frame indefinitely.
pub(crate) const SYNC_OUTPUT_MAX_BYTES: usize = 1024 * 1024;

/// Whether `bytes` only move, hide, show or reshape the cursor, so every cell stays as it was.
/// Anything else, including a sequence cut in two by a read, counts as a change.
pub(super) fn only_moves_cursor(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while let Some((&first, tail)) = rest.split_first() {
        rest = match first {
            // BEL, backspace, carriage return.
            0x07 | 0x08 | b'\r' => tail,
            0x1b => {
                let Some(sequence) = tail.strip_prefix(b"[") else {
                    return false;
                };
                let Some(end) = sequence
                    .iter()
                    .position(|byte| (0x40..=0x7e).contains(byte))
                else {
                    return false;
                };
                let (params, after) = sequence.split_at(end);
                let numbers =
                    |params: &[u8]| params.iter().all(|&b| b.is_ascii_digit() || b == b';');
                let moves = match after[0] {
                    b'A'..=b'H' | b'a' | b'd' | b'e' | b'f' | b'`' => numbers(params),
                    // Show and hide the cursor.
                    b'h' | b'l' => params == b"?25",
                    // Cursor style.
                    b'q' => params.strip_suffix(b" ").is_some_and(numbers),
                    _ => false,
                };
                if !moves {
                    return false;
                }
                &after[1..]
            }
            _ => return false,
        };
    }
    !bytes.is_empty()
}

/// What one feed of a chunk of the shell's output produced.
pub(super) struct FeedOutcome {
    /// The replies to the queries in the chunk.
    pub replies: Vec<u8>,
    /// Whether the program now holds its output back (synchronized output).
    pub sync_output: bool,
    /// Whether a `?2026l` ended a synchronized frame in this chunk, even when a `?2026h`
    /// opened a new frame in the same chunk.
    pub completed_sync_frame: bool,
}

/// Feeds `bytes` to `parser`. The sequences `vt100` does not handle are normalized by the
/// parser's own streaming normalizer, so a sequence split across reads normalizes like a whole
/// one.
pub(super) fn feed_parser_with_callbacks(
    parser: &mut vt100::Parser<TerminalQueryHandler>,
    bytes: &[u8],
    colors: TerminalColors,
    sync_output: bool,
) -> FeedOutcome {
    // Mode 2026 is terminal-wide. If another parser entered it, capture this parser's previous
    // complete frame before its first synchronized mutation as well.
    let inherited_screen = if sync_output && !parser.callbacks().sync_output {
        Some(parser.screen().clone())
    } else {
        None
    };
    {
        let cb = parser.callbacks_mut();
        cb.replies.clear();
        cb.completed_sync_frame = false;
        cb.fg_rgb = colors.fg;
        cb.bg_rgb = colors.bg;
        if let Some(screen) = inherited_screen {
            cb.sync_screen = Some(screen);
            cb.sync_output_bytes = 0;
        } else if !sync_output && cb.sync_output {
            cb.sync_screen = None;
            cb.sync_output_bytes = 0;
            cb.sync_revision = cb.sync_revision.wrapping_add(1);
        }
        cb.sync_output = sync_output;
        // The shaped rows of a Command block stay while only its cursor moves.
        if !only_moves_cursor(bytes) {
            cb.sync_revision = cb.sync_revision.wrapping_add(1);
        }
    }
    let normalized = parser.callbacks_mut().vt_normalizer.push(bytes);
    let cb = parser.callbacks_mut();
    let erased = cb.erase_scan.count(&normalized);
    if cb.sync_screen.is_none() {
        cb.erases_before_sync = cb.erases;
    }
    cb.erases += erased;
    parser.process(&normalized);
    let cb = parser.callbacks_mut();
    if cb.sync_output {
        cb.sync_output_bytes = cb.sync_output_bytes.saturating_add(normalized.len());
        if cb.sync_output_bytes >= SYNC_OUTPUT_MAX_BYTES {
            cb.sync_output = false;
            cb.sync_screen = None;
            cb.sync_revision = cb.sync_revision.wrapping_add(1);
            cb.sync_output_bytes = 0;
        }
    }
    FeedOutcome {
        replies: std::mem::take(&mut cb.replies),
        sync_output: cb.sync_output,
        completed_sync_frame: std::mem::take(&mut cb.completed_sync_frame),
    }
}

#[cfg(test)]
mod cursor_move_tests {
    use super::only_moves_cursor;

    #[test]
    fn only_moves_cursor_accepts_moves_and_nothing_that_touches_a_cell() {
        for moves in [
            "\x08",
            "\r",
            "\x07",
            "\x1b[A",
            "\x1b[12C",
            "\x1b[3;14H",
            "\x1b[5G",
            "\x1b[2d",
            "\x1b[?25l\x1b[1;2f\x1b[?25h",
            "\x1b[6 q",
        ] {
            assert!(only_moves_cursor(moves.as_bytes()), "{moves:?}");
        }
        for changes in [
            "",
            "a",
            "\n",
            "\x1b[K",
            "\x1b[2J",
            "\x1b[1;31m",
            "\x1b[3S",
            "\x1b[@",
            "\x1b[P",
            "\x1b[?1049h",
            "\x1b[?2026h",
            "\x1bM",
            "\x1bc",
            "\x1b[",
            "\x1b",
            "\x1b[3Cx",
            "\x1b]0;title\x07",
        ] {
            assert!(!only_moves_cursor(changes.as_bytes()), "{changes:?}");
        }
    }
}
