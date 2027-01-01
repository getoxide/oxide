//! The screen parsers: the one behind the full-screen grid and the running block's, the modes
//! their programs asked for, and the size of the PTY.

use std::cell::RefCell;
use std::num::NonZeroU16;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use oxide_core::LockExt as _;

use super::block::{build_finished_block_screen, nz};
use super::query::{TerminalColors, TerminalQueryHandler, feed_parser_with_callbacks};
use super::{Effect, TerminalModel};
use crate::grid_element::Osc8Snapshot;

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
    pub(crate) fn build(self) -> Rewrapped {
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
    pub(crate) fn fullscreen_parser_handle(
        &self,
    ) -> Arc<Mutex<vt100::Parser<TerminalQueryHandler>>> {
        Arc::clone(&self.fullscreen_parser)
    }

    pub(crate) fn is_alternate_screen(&self) -> bool {
        self.fullscreen_parser
            .lock_recover()
            .screen()
            .alternate_screen()
    }

    pub(crate) fn fullscreen_scrollback_len(&self) -> usize {
        let guard = self.fullscreen_parser.lock_recover();
        super::visible_screen(&guard).scrollback_len()
    }

    pub(crate) fn fullscreen_screen_size(&self) -> (NonZeroU16, NonZeroU16) {
        let guard = self.fullscreen_parser.lock_recover();
        super::visible_screen(&guard).size()
    }

    pub(crate) fn fullscreen_osc8_snapshot(&self) -> Osc8Snapshot {
        let guard = self.fullscreen_parser.lock_recover();
        guard
            .callbacks()
            .osc8
            .snapshot(super::visible_screen(&guard))
    }

    pub(crate) fn allows_fullscreen_scrollback(&self) -> bool {
        self.ssh_session.is_some() || self.remote_foreground_active
    }

    pub(crate) fn fullscreen_parser_active(&self) -> bool {
        self.is_alternate_screen() || self.ssh_session.is_some() || self.remote_foreground_active
    }

    pub(crate) fn is_fullscreen_viewport(&self) -> bool {
        self.is_alternate_screen()
            || (self.ssh_session.is_some() && !self.ssh_peek_blocks)
            || self.remote_foreground_active
    }

    pub(crate) fn clear_fullscreen_scrollback(&mut self) {
        self.fullscreen_parser
            .lock_recover()
            .screen_mut()
            .clear_scrollback();
    }

    /// A command ended: whatever full-screen mode it left on goes with it, as when each command
    /// has its own terminal. A program killed before it restored the screen would otherwise keep
    /// the Terminal full-screen with its last frame.
    pub(crate) fn leave_fullscreen(&mut self) {
        let needs_reset = {
            let parser = self.fullscreen_parser.lock_recover();
            let screen = parser.screen();
            screen.alternate_screen()
                || screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None
                || screen.bracketed_paste()
                || screen.application_cursor()
                || parser.callbacks().focus_reporting
                || parser.callbacks().kitty_keyboard.any_active()
                || self.ssh_session.is_some()
        };
        if needs_reset {
            {
                let mut parser = self.fullscreen_parser.lock_recover();
                parser.process(
                    b"\x1b[?1049l\x1b[?1047l\x1b[?47l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?1015l\x1b[?2004l\x1b[?1l\x1b[?25h",
                );
                parser.callbacks_mut().focus_reporting = false;
                parser.callbacks_mut().kitty_keyboard.clear();
            }
            self.emit(Effect::LeftFullscreen);
        }
    }

    pub(super) fn reset_fullscreen_parser(&mut self) {
        self.fullscreen_parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            nz(self.pty_rows),
            nz(self.pty_cols),
            FULLSCREEN_SCROLLBACK_LINES,
            TerminalQueryHandler::default(),
        )));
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

    pub(crate) fn active_focus_reporting(&self) -> bool {
        let fs_focus = {
            let parser = self.fullscreen_parser.lock_recover();
            let screen = parser.screen();
            if screen.alternate_screen() || self.allows_fullscreen_scrollback() {
                return parser.callbacks().focus_reporting;
            }
            parser.callbacks().focus_reporting
        };
        if fs_focus {
            return true;
        }
        self.active_block_parser()
            .is_some_and(|p| p.lock_recover().callbacks().focus_reporting)
    }

    /// Tells a program that asked for it that the Terminal gained or lost focus.
    pub(crate) fn send_focus_report(&mut self, focused: bool) {
        if self.active_focus_reporting() {
            let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            self.emit(Effect::Write(seq.to_vec()));
        }
    }

    pub(crate) fn active_bracketed_paste(&self) -> bool {
        let fs_paste = {
            let parser = self.fullscreen_parser.lock_recover();
            let screen = parser.screen();
            if screen.alternate_screen() || self.allows_fullscreen_scrollback() {
                return screen.bracketed_paste();
            }
            screen.bracketed_paste()
        };
        if fs_paste {
            return true;
        }
        self.active_block_parser()
            .is_some_and(|p| p.lock_recover().screen().bracketed_paste())
    }

    pub(crate) fn active_application_cursor(&self) -> bool {
        let fs_app = {
            let parser = self.fullscreen_parser.lock_recover();
            let screen = parser.screen();
            if screen.alternate_screen() || self.allows_fullscreen_scrollback() {
                return screen.application_cursor();
            }
            screen.application_cursor()
        };
        if fs_app {
            return true;
        }
        self.active_block_parser()
            .is_some_and(|p| p.lock_recover().screen().application_cursor())
    }

    pub(crate) fn active_kitty_keyboard_flags(&self) -> u8 {
        // Windows ConPTY drops Kitty `CSI u` input sequences (including `CSI 99;5 u` for Ctrl+C)
        // instead of forwarding them to the child process; keep legacy byte encoding on Windows.
        if cfg!(windows) {
            return 0;
        }
        let fs_flags = {
            let parser = self.fullscreen_parser.lock_recover();
            let screen = parser.screen();
            if screen.alternate_screen() || self.allows_fullscreen_scrollback() {
                return parser
                    .callbacks()
                    .kitty_keyboard
                    .flags(screen.alternate_screen());
            }
            parser.callbacks().kitty_keyboard.flags(false)
        };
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

    pub(crate) fn active_mouse_protocol(
        &self,
    ) -> (vt100::MouseProtocolMode, vt100::MouseProtocolEncoding) {
        let (mode, encoding) = {
            let parser = self.fullscreen_parser.lock_recover();
            let screen = parser.screen();
            let mode = screen.mouse_protocol_mode();
            let encoding = screen.mouse_protocol_encoding();
            if screen.alternate_screen()
                || self.allows_fullscreen_scrollback()
                || mode != vt100::MouseProtocolMode::None
            {
                return (mode, encoding);
            }
            (mode, encoding)
        };
        if let Some(parser) = self.active_block_parser() {
            let guard = parser.lock_recover();
            let bscreen = guard.screen();
            let bmode = bscreen.mouse_protocol_mode();
            if bmode != vt100::MouseProtocolMode::None {
                return (bmode, bscreen.mouse_protocol_encoding());
            }
        }
        (mode, encoding)
    }

    pub(super) fn feed_fullscreen_parser(
        &mut self,
        bytes: &[u8],
        colors: TerminalColors,
        suppress_side_effects: bool,
    ) {
        let (prev_sb, was_alt, replies, sync_output, completed, next_sb, is_alt) = {
            let mut parser = self.fullscreen_parser.lock_recover();
            let prev_sb = parser.screen().scrollback_len();
            let was_alt = parser.screen().alternate_screen();
            let outcome = feed_parser_with_callbacks(&mut parser, bytes, colors, self.sync_output);
            let (replies, sync_output) = (outcome.replies, outcome.sync_output);
            let completed = outcome.completed_sync_frame;
            if suppress_side_effects {
                parser.callbacks_mut().pending_clipboard = None;
            }
            let next_sb = parser.screen().scrollback_len();
            let is_alt = parser.screen().alternate_screen();
            if !is_alt {
                parser.callbacks_mut().kitty_keyboard.clear_alt();
            }
            (
                prev_sb,
                was_alt,
                replies,
                sync_output,
                completed,
                next_sb,
                is_alt,
            )
        };
        if !suppress_side_effects {
            self.apply_clipboard_writes();
        }
        if !was_alt && !is_alt && next_sb > prev_sb {
            self.emit(Effect::ScrollbackGrew(next_sb - prev_sb));
        }
        if !suppress_side_effects && !replies.is_empty() {
            self.emit(Effect::Write(replies));
        }
        self.sync_output = sync_output;
        if completed {
            self.completed_sync_frame = true;
        }
    }

    /// Takes any validated write-only OSC 52 clipboard payloads for the OS clipboard.
    pub(super) fn apply_clipboard_writes(&mut self) {
        let fs_text = self
            .fullscreen_parser
            .lock_recover()
            .callbacks_mut()
            .pending_clipboard
            .take();
        if let Some(text) = fs_text {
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
    pub(crate) fn resize(&mut self, rows: u16, cols: u16) -> Resize {
        if rows == self.pty_rows && cols == self.pty_cols {
            return Resize::Unchanged;
        }
        self.pty_rows = rows;
        self.pty_cols = cols;
        {
            let mut parser = self.fullscreen_parser.lock_recover();
            parser.screen_mut().set_size(nz(rows), nz(cols));
            let cb = parser.callbacks_mut();
            cb.sync_revision = cb.sync_revision.wrapping_add(1);
        }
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
                        let cb = parser.callbacks_mut();
                        cb.sync_revision = cb.sync_revision.wrapping_add(1);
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
    pub(crate) fn collect_rewrap(&self, mut rewrap: Rewrap) -> Option<Rewrap> {
        rewrap.blocks = self
            .blocks
            .iter()
            .filter(|b| b.ended && b.wrapped_cols != rewrap.cols)
            .map(|b| (b.token.clone(), b.output.clone()))
            .collect();
        (!rewrap.blocks.is_empty()).then_some(rewrap)
    }

    pub(crate) fn apply_rewrap(&mut self, rewrapped: Rewrapped) {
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
