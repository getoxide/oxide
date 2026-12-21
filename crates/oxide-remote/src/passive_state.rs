//! Passive escape-sequence observer for `oxide-remote`.
//!
//! Reads a copy of the raw PTY output stream without ever modifying or delaying it, tracking the
//! minimal terminal state needed to restore keyboard mode, alternate screen, title, and OSC 7501
//! status on reattach.

use std::collections::BTreeMap;

use crate::protocol::{PassiveTerminalState, RemoteTerminalStatus};

const MAX_SEQ_LEN: usize = 4096;
const MAX_KKP_STACK: usize = 16;
const MAX_OSC_7501_RECORDS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Osc7501State {
    Idle,
    Done,
    Error,
    Working,
    Blocked,
}

#[derive(Debug, Clone, Default)]
struct Osc7501Tracker {
    records: BTreeMap<String, Osc7501State>,
    turn_open: bool,
    status: Option<RemoteTerminalStatus>,
}

impl Osc7501Tracker {
    fn feed_payload(&mut self, payload: &str) {
        let field = |name: &str| payload.split(':').find_map(|f| f.strip_prefix(name));
        let state = match field("state=") {
            Some("idle") => Some(Osc7501State::Idle),
            Some("working") => Some(Osc7501State::Working),
            Some("blocked") => Some(Osc7501State::Blocked),
            Some("done") => Some(Osc7501State::Done),
            Some("error") => Some(Osc7501State::Error),
            Some("clear") => None,
            _ => return,
        };
        let id: String = field("id=").unwrap_or_default().chars().take(128).collect();
        match state {
            Some(s) => {
                if self.records.len() < MAX_OSC_7501_RECORDS || self.records.contains_key(&id) {
                    self.records.insert(id, s);
                }
            }
            None if id.is_empty() => self.records.clear(),
            None => {
                self.records.remove(&id);
            }
        }
        let max_state = self.records.values().max().copied();
        self.status = match max_state {
            Some(Osc7501State::Working) => Some(RemoteTerminalStatus::Working),
            Some(Osc7501State::Blocked) => Some(RemoteTerminalStatus::NeedsInput),
            Some(Osc7501State::Done) => Some(RemoteTerminalStatus::Done),
            Some(Osc7501State::Error) => Some(RemoteTerminalStatus::Failed),
            Some(Osc7501State::Idle) | None if self.turn_open => Some(RemoteTerminalStatus::Done),
            Some(Osc7501State::Idle) | None => self
                .status
                .filter(|s| matches!(s, RemoteTerminalStatus::Done | RemoteTerminalStatus::Failed)),
        };
        match max_state {
            Some(Osc7501State::Working) => self.turn_open = true,
            Some(Osc7501State::Blocked) => {}
            _ => self.turn_open = false,
        }
    }
}

#[derive(Debug, Clone)]
enum ParserState {
    Ground,
    Esc,
    Csi(Vec<u8>),
    Osc(Vec<u8>),
    OscEsc(Vec<u8>),
}

/// Streaming passive observer for KKP, alternate screen, OSC 7501, and OSC 0/1/2 title.
#[derive(Debug, Clone)]
pub struct PassiveStateTracker {
    parser: ParserState,
    kkp_stack: Vec<u32>,
    alt_screen: bool,
    last_osc_7501: Option<String>,
    last_title: Option<String>,
    osc_7501_tracker: Osc7501Tracker,
}

impl Default for PassiveStateTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl PassiveStateTracker {
    /// Creates a new [`PassiveStateTracker`] in its initial ground state.
    pub fn new() -> Self {
        Self {
            parser: ParserState::Ground,
            kkp_stack: Vec::new(),
            alt_screen: false,
            last_osc_7501: None,
            last_title: None,
            osc_7501_tracker: Osc7501Tracker::default(),
        }
    }

    /// Feeds raw PTY output bytes into the passive observer.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.step(b);
        }
    }

    /// Returns a snapshot of the currently observed [`PassiveTerminalState`].
    pub fn snapshot(&self) -> PassiveTerminalState {
        PassiveTerminalState {
            kkp_flags: self.kkp_stack.last().copied().unwrap_or(0),
            alt_screen: self.alt_screen,
            last_osc_7501: self.last_osc_7501.clone(),
            last_title: self.last_title.clone(),
            osc_7501_status: self.osc_7501_tracker.status,
        }
    }

    fn step(&mut self, b: u8) {
        let state = std::mem::replace(&mut self.parser, ParserState::Ground);
        self.parser = match state {
            ParserState::Ground => {
                if b == 0x1b {
                    ParserState::Esc
                } else {
                    ParserState::Ground
                }
            }
            ParserState::Esc => match b {
                b'[' => ParserState::Csi(Vec::with_capacity(32)),
                b']' => ParserState::Osc(Vec::with_capacity(64)),
                0x1b => ParserState::Esc,
                _ => ParserState::Ground,
            },
            ParserState::Csi(mut buf) => {
                if b == 0x1b {
                    ParserState::Esc
                } else if (0x40..=0x7e).contains(&b) {
                    self.handle_csi(&buf, b);
                    ParserState::Ground
                } else if buf.len() < MAX_SEQ_LEN {
                    buf.push(b);
                    ParserState::Csi(buf)
                } else {
                    ParserState::Ground
                }
            }
            ParserState::Osc(mut buf) => match b {
                0x07 => {
                    self.handle_osc(&buf);
                    ParserState::Ground
                }
                0x1b => ParserState::OscEsc(buf),
                _ if buf.len() < MAX_SEQ_LEN => {
                    buf.push(b);
                    ParserState::Osc(buf)
                }
                _ => ParserState::Ground,
            },
            ParserState::OscEsc(mut buf) => {
                if b == b'\\' {
                    self.handle_osc(&buf);
                    ParserState::Ground
                } else if b == 0x1b {
                    ParserState::Esc
                } else if buf.len() + 2 <= MAX_SEQ_LEN {
                    buf.push(0x1b);
                    buf.push(b);
                    ParserState::Osc(buf)
                } else {
                    ParserState::Ground
                }
            }
        };
    }

    fn handle_csi(&mut self, params: &[u8], final_byte: u8) {
        let Ok(text) = std::str::from_utf8(params) else {
            return;
        };
        if final_byte == b'u' {
            if let Some(rest) = text.strip_prefix('>') {
                let flags = rest.trim().parse::<u32>().unwrap_or(0);
                if self.kkp_stack.len() >= MAX_KKP_STACK {
                    self.kkp_stack.remove(0);
                }
                self.kkp_stack.push(flags);
            } else if let Some(rest) = text.strip_prefix('<') {
                let count = rest.trim().parse::<usize>().unwrap_or(1).max(1);
                let new_len = self.kkp_stack.len().saturating_sub(count);
                self.kkp_stack.truncate(new_len);
            } else if let Some(rest) = text.strip_prefix('=') {
                let mut parts = rest.split(';');
                let flags = parts
                    .next()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                let mode = parts
                    .next()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(1);
                let current = self.kkp_stack.last().copied().unwrap_or(0);
                let next = match mode {
                    2 => current | flags,
                    3 => current & !flags,
                    _ => flags,
                };
                if let Some(top) = self.kkp_stack.last_mut() {
                    *top = next;
                } else {
                    self.kkp_stack.push(next);
                }
            }
            return;
        }
        if (final_byte == b'h' || final_byte == b'l')
            && let Some(rest) = text.strip_prefix('?')
        {
            for part in rest.split(';') {
                if matches!(part, "1049" | "1047" | "47") {
                    self.alt_screen = final_byte == b'h';
                }
            }
        }
    }

    fn handle_osc(&mut self, buf: &[u8]) {
        let Ok(text) = std::str::from_utf8(buf) else {
            return;
        };
        let Some((code, payload)) = text.split_once(';') else {
            return;
        };
        match code {
            "7501" => {
                self.last_osc_7501 = Some(payload.to_owned());
                self.osc_7501_tracker.feed_payload(payload);
            }
            "0" | "1" | "2" => {
                self.last_title = Some(payload.to_owned());
            }
            _ => {}
        }
    }
}

/// Builds a minimal escape-sequence preamble to restore tracked state on reattach.
pub fn restore_preamble(state: &PassiveTerminalState) -> Vec<u8> {
    let mut out = Vec::new();
    if state.alt_screen {
        out.extend_from_slice(b"\x1b[?1049h");
    }
    if state.kkp_flags != 0 {
        out.extend_from_slice(format!("\x1b[>{}u", state.kkp_flags).as_bytes());
    }
    if let Some(title) = &state.last_title {
        out.extend_from_slice(format!("\x1b]2;{title}\x07").as_bytes());
    }
    if let Some(status) = &state.last_osc_7501 {
        out.extend_from_slice(format!("\x1b]7501;{status}\x07").as_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_kkp_stack_alt_screen_osc_7501_and_title_across_split_chunks() {
        let mut tracker = PassiveStateTracker::new();
        tracker.feed(b"\x1b[>1u\x1b[?104");
        tracker.feed(b"9h\x1b]2;nvim main.rs\x07\x1b]7501;wor");
        tracker.feed(b"king\x1b\\");

        let snap = tracker.snapshot();
        assert_eq!(snap.kkp_flags, 1);
        assert!(snap.alt_screen);
        assert_eq!(snap.last_title.as_deref(), Some("nvim main.rs"));
        assert_eq!(snap.last_osc_7501.as_deref(), Some("working"));

        // Push another KKP mode, then pop it and exit alt-screen.
        tracker.feed(b"\x1b[>9u");
        assert_eq!(tracker.snapshot().kkp_flags, 9);
        tracker.feed(b"\x1b[<1u\x1b[?1049l");
        let snap2 = tracker.snapshot();
        assert_eq!(snap2.kkp_flags, 1);
        assert!(!snap2.alt_screen);
    }

    #[test]
    fn restore_preamble_reconstructs_active_modes() {
        let state = PassiveTerminalState {
            kkp_flags: 9,
            alt_screen: true,
            last_osc_7501: Some("waiting".to_owned()),
            last_title: Some("htop".to_owned()),
            osc_7501_status: Some(RemoteTerminalStatus::NeedsInput),
        };
        let preamble = restore_preamble(&state);
        let text = String::from_utf8(preamble).unwrap();
        assert!(text.contains("\x1b[?1049h"));
        assert!(text.contains("\x1b[>9u"));
        assert!(text.contains("\x1b]2;htop\x07"));
        assert!(text.contains("\x1b]7501;waiting\x07"));
    }

    #[test]
    fn tracks_osc_7501_status_transitions_including_working_to_idle_done_blocked_and_error() {
        let mut tracker = PassiveStateTracker::new();
        tracker.feed(b"\x1b]7501;state=working\x07");
        assert_eq!(
            tracker.snapshot().osc_7501_status,
            Some(RemoteTerminalStatus::Working)
        );
        // working -> idle resolves to Done
        tracker.feed(b"\x1b]7501;state=idle\x07");
        assert_eq!(
            tracker.snapshot().osc_7501_status,
            Some(RemoteTerminalStatus::Done)
        );
        // blocked -> NeedsInput
        tracker.feed(b"\x1b]7501;state=blocked:kind=permission\x07");
        assert_eq!(
            tracker.snapshot().osc_7501_status,
            Some(RemoteTerminalStatus::NeedsInput)
        );
        // error -> Failed
        tracker.feed(b"\x1b]7501;state=error\x07");
        assert_eq!(
            tracker.snapshot().osc_7501_status,
            Some(RemoteTerminalStatus::Failed)
        );
        // done -> Done
        tracker.feed(b"\x1b]7501;state=done\x07");
        assert_eq!(
            tracker.snapshot().osc_7501_status,
            Some(RemoteTerminalStatus::Done)
        );
    }
}
