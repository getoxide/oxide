//! The screen parsers: the one behind the full-screen grid and the running block's, the modes
//! their programs asked for, and the size of the PTY.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use oxide_core::{LockExt as _, normalize_vt_sequences};

use super::block::{build_finished_block_screen, nz};
use super::query::{TerminalColors, TerminalQueryHandler, feed_parser_with_callbacks};
use super::{Effect, TerminalModel};

pub(super) const FULLSCREEN_SCROLLBACK_LINES: usize = 10_000;

/// What a new PTY size asks of the view.
pub enum Resize {
    Unchanged,
    /// The new size is the one to tell the shell.
    Done,
    /// As `Done`, and finished blocks are to be wrapped again.
    Rewrap(Rewrap),
}

/// A finished block's output, to be wrapped again off the UI thread.
pub struct Rewrap {
    rows: u16,
    cols: u16,
    blocks: Vec<(String, String)>,
}

/// A finished block's screen at its new width.
pub struct Rewrapped {
    cols: u16,
    blocks: Vec<(String, (vt100::Screen, bool, u32, u32))>,
}

impl Rewrap {
    pub(in crate::terminal) fn build(self) -> Rewrapped {
        let (rows, cols) = (self.rows, self.cols);
        Rewrapped {
            cols,
            blocks: self
                .blocks
                .into_iter()
                .map(|(token, output)| (token, build_finished_block_screen(&output, rows, cols)))
                .collect(),
        }
    }
}

impl TerminalModel {
    pub(in crate::terminal) fn fullscreen_parser_active(&self) -> bool {
        self.fullscreen_parser.screen().alternate_screen() || self.ssh_session.is_some()
    }

    pub(in crate::terminal) fn is_fullscreen_viewport(&self) -> bool {
        self.fullscreen_parser.screen().alternate_screen()
            || (self.ssh_session.is_some() && !self.ssh_peek_blocks)
    }

    /// The full-screen parser's screen as drawn until it changes.
    pub(in crate::terminal) fn fullscreen_snapshot(&mut self) -> Rc<RefCell<vt100::Screen>> {
        self.fullscreen_screen
            .get_or_insert_with(|| Rc::new(RefCell::new(self.fullscreen_parser.screen().clone())))
            .clone()
    }

    pub(in crate::terminal) fn clear_fullscreen_scrollback(&mut self) {
        self.fullscreen_parser.screen_mut().clear_scrollback();
        self.fullscreen_screen = None;
    }

    /// A command ended: whatever full-screen mode it left on goes with it, as when each command
    /// has its own terminal. A program killed before it restored the screen would otherwise keep
    /// the Terminal full-screen with its last frame.
    pub(in crate::terminal) fn leave_fullscreen(&mut self) {
        let screen = self.fullscreen_parser.screen();
        let needs_reset = screen.alternate_screen()
            || screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None
            || screen.bracketed_paste()
            || screen.application_cursor()
            || self.fullscreen_parser.callbacks().focus_reporting
            || self
                .fullscreen_parser
                .callbacks()
                .kitty_keyboard
                .any_active()
            || self.ssh_session.is_some();
        if needs_reset {
            self.fullscreen_parser.process(
                b"\x1b[?1049l\x1b[?1047l\x1b[?47l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?1015l\x1b[?2004l\x1b[?1l\x1b[?25h",
            );
            self.fullscreen_parser.callbacks_mut().focus_reporting = false;
            self.fullscreen_parser
                .callbacks_mut()
                .kitty_keyboard
                .clear();
            self.fullscreen_screen = None;
            self.emit(Effect::LeftFullscreen);
        }
    }

    pub(super) fn reset_fullscreen_parser(&mut self) {
        self.fullscreen_parser = vt100::Parser::new_with_callbacks(
            nz(self.pty_rows),
            nz(self.pty_cols),
            FULLSCREEN_SCROLLBACK_LINES,
            TerminalQueryHandler::default(),
        );
        self.fullscreen_screen = None;
        self.emit(Effect::FullscreenReset);
    }

    pub(super) fn active_block_parser(
        &self,
    ) -> Option<&Arc<Mutex<vt100::Parser<TerminalQueryHandler>>>> {
        let token = self.active_token.as_ref()?;
        self.blocks
            .iter()
            .find(|b| &b.token == token && b.started && !b.ended)
            .map(|b| &b.parser)
    }

    pub(in crate::terminal) fn active_focus_reporting(&self) -> bool {
        let screen = self.fullscreen_parser.screen();
        if screen.alternate_screen() || self.ssh_session.is_some() {
            return self.fullscreen_parser.callbacks().focus_reporting;
        }
        if self.fullscreen_parser.callbacks().focus_reporting {
            return true;
        }
        self.active_block_parser()
            .is_some_and(|p| p.lock_recover().callbacks().focus_reporting)
    }

    /// Tells a program that asked for it that the Terminal gained or lost focus.
    pub(in crate::terminal) fn send_focus_report(&mut self, focused: bool) {
        if self.active_focus_reporting() {
            let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            self.emit(Effect::Write(seq.to_vec()));
        }
    }

    pub(in crate::terminal) fn active_bracketed_paste(&self) -> bool {
        let screen = self.fullscreen_parser.screen();
        if screen.alternate_screen() || self.ssh_session.is_some() {
            return screen.bracketed_paste();
        }
        if screen.bracketed_paste() {
            return true;
        }
        self.active_block_parser()
            .is_some_and(|p| p.lock_recover().screen().bracketed_paste())
    }

    pub(in crate::terminal) fn active_application_cursor(&self) -> bool {
        let screen = self.fullscreen_parser.screen();
        if screen.alternate_screen() || self.ssh_session.is_some() {
            return screen.application_cursor();
        }
        if screen.application_cursor() {
            return true;
        }
        self.active_block_parser()
            .is_some_and(|p| p.lock_recover().screen().application_cursor())
    }

    pub(in crate::terminal) fn active_kitty_keyboard_flags(&self) -> u8 {
        // Windows ConPTY drops Kitty `CSI u` input sequences (including `CSI 99;5 u` for Ctrl+C)
        // instead of forwarding them to the child process; keep legacy byte encoding on Windows.
        if cfg!(windows) {
            return 0;
        }
        let screen = self.fullscreen_parser.screen();
        if screen.alternate_screen() || self.ssh_session.is_some() {
            return self
                .fullscreen_parser
                .callbacks()
                .kitty_keyboard
                .flags(screen.alternate_screen());
        }
        let fs_flags = self
            .fullscreen_parser
            .callbacks()
            .kitty_keyboard
            .flags(false);
        if fs_flags != 0 {
            return fs_flags;
        }
        self.active_block_parser().map_or(0, |p| {
            let guard = p.lock_recover();
            guard
                .callbacks()
                .kitty_keyboard
                .flags(guard.screen().alternate_screen())
        })
    }

    pub(in crate::terminal) fn active_mouse_protocol(
        &self,
    ) -> (vt100::MouseProtocolMode, vt100::MouseProtocolEncoding) {
        let screen = self.fullscreen_parser.screen();
        let mode = screen.mouse_protocol_mode();
        if screen.alternate_screen()
            || self.ssh_session.is_some()
            || mode != vt100::MouseProtocolMode::None
        {
            return (mode, screen.mouse_protocol_encoding());
        }
        if let Some(parser) = self.active_block_parser() {
            let guard = parser.lock_recover();
            let bscreen = guard.screen();
            let bmode = bscreen.mouse_protocol_mode();
            if bmode != vt100::MouseProtocolMode::None {
                return (bmode, bscreen.mouse_protocol_encoding());
            }
        }
        (mode, screen.mouse_protocol_encoding())
    }

    pub(super) fn feed_fullscreen_parser(&mut self, bytes: &[u8], colors: TerminalColors) {
        let prev_sb = self.fullscreen_parser.screen().scrollback_len();
        let was_alt = self.fullscreen_parser.screen().alternate_screen();
        let normalized = normalize_vt_sequences(bytes);
        let (replies, sync_output) = feed_parser_with_callbacks(
            &mut self.fullscreen_parser,
            &normalized,
            colors,
            self.sync_output,
        );
        self.apply_clipboard_writes();
        self.fullscreen_screen = None;
        let next_sb = self.fullscreen_parser.screen().scrollback_len();
        let is_alt = self.fullscreen_parser.screen().alternate_screen();
        if !is_alt {
            self.fullscreen_parser
                .callbacks_mut()
                .kitty_keyboard
                .clear_alt();
        }
        if !was_alt && !is_alt && next_sb > prev_sb {
            self.emit(Effect::ScrollbackGrew(next_sb - prev_sb));
        }
        if !replies.is_empty() {
            self.emit(Effect::Write(replies));
        }
        self.sync_output = sync_output;
    }

    /// Takes any validated write-only OSC 52 clipboard payloads for the OS clipboard.
    pub(super) fn apply_clipboard_writes(&mut self) {
        if let Some(text) = self
            .fullscreen_parser
            .callbacks_mut()
            .pending_clipboard
            .take()
        {
            self.emit(Effect::CopyToClipboard(text));
        }
        let text = self.active_block_parser().and_then(|parser| {
            parser
                .lock_recover()
                .callbacks_mut()
                .pending_clipboard
                .take()
        });
        if let Some(text) = text {
            self.emit(Effect::CopyToClipboard(text));
        }
    }

    /// Takes the PTY's new size. Running blocks resize in place, so live programs keep their
    /// state.
    pub(in crate::terminal) fn resize(&mut self, rows: u16, cols: u16) -> Resize {
        if rows == self.pty_rows && cols == self.pty_cols {
            return Resize::Unchanged;
        }
        self.pty_rows = rows;
        self.pty_cols = cols;
        self.fullscreen_parser
            .screen_mut()
            .set_size(nz(rows), nz(cols));
        self.fullscreen_screen = None;
        self.pty_screen = Rc::new(RefCell::new(
            vt100::Parser::new(nz(rows), nz(cols), 0).screen().clone(),
        ));
        let mut needs_finished_rewrap = false;
        for block in &mut self.blocks {
            if !block.ended {
                let resized = {
                    let mut parser = block.parser.lock_recover();
                    let cur = parser.screen().size();
                    if cur.0.get() != rows || cur.1.get() != cols {
                        parser.screen_mut().set_size(nz(rows), nz(cols));
                        true
                    } else {
                        false
                    }
                };
                block.wrapped_cols = cols;
                if resized {
                    block.screen_cache = None;
                    block.metrics_dirty = true;
                    block.line_cache.borrow_mut().clear();
                    block.selection = None;
                }
            } else if block.wrapped_cols != cols {
                needs_finished_rewrap = true;
            }
        }
        if needs_finished_rewrap {
            Resize::Rewrap(Rewrap {
                rows,
                cols,
                blocks: Vec::new(),
            })
        } else {
            Resize::Done
        }
    }

    /// Reads the finished blocks still wrapped at another width, once resizing has settled.
    pub(in crate::terminal) fn collect_rewrap(&self, mut rewrap: Rewrap) -> Option<Rewrap> {
        rewrap.blocks = self
            .blocks
            .iter()
            .filter(|b| b.ended && b.wrapped_cols != rewrap.cols)
            .map(|b| (b.token.clone(), b.output.clone()))
            .collect();
        (!rewrap.blocks.is_empty()).then_some(rewrap)
    }

    pub(in crate::terminal) fn apply_rewrap(&mut self, rewrapped: Rewrapped) {
        for (token, (screen, has_visible, start_row, content_rows)) in rewrapped.blocks {
            if let Some(block) = self.blocks.iter_mut().find(|b| b.token == token) {
                block.screen_cache = Some(Rc::new(RefCell::new(screen)));
                block.metrics_dirty = false;
                block.has_visible_output = has_visible;
                block.start_row = start_row;
                block.content_rows = content_rows;
                block.wrapped_cols = rewrapped.cols;
                block.line_cache.borrow_mut().clear();
                block.selection = None;
            }
        }
    }
}
