//! What happens to a Terminal's shell and to the commands entered into it.

use std::sync::Arc;

use super::block::{CommandBlock, compact_finished_block};
use super::history::{MAX_COMMAND_HISTORY, record_shared_history_entry};
use super::write_queue::PtyWriteQueue;
use super::{Effect, TerminalModel, now_ms};
use crate::history::CommandHistory;
use crate::saved_session::{
    SESSION_BLOCKS, SESSION_OUTPUT, TerminalSession as PersistedTerminalSession,
    TerminalSessionBlock,
};
use oxide_ui::preferences;
use oxide_ui::storage::keys;

/// The most Command blocks a Terminal keeps.
const BLOCK_LIMIT: usize = 24;

/// The exit status of a command the user stopped with Ctrl+C.
const CTRL_C_EXIT: i32 = 130;

fn change_directory_line(cwd: &str, windows: bool) -> String {
    if windows {
        format!(" Set-Location -LiteralPath '{}'\r", cwd.replace('\'', "''"))
    } else {
        format!(" cd -- '{}' 2>/dev/null\n", cwd.replace('\'', "'\\''"))
    }
}

impl TerminalModel {
    /// What shows as soon as a command is entered, before its shell has it. Returns the block's
    /// token.
    pub(crate) fn begin_block(&mut self, command: String) -> String {
        let token = format!("blk-{}-{}", self.tab_id, now_ms());
        self.blocks.push(CommandBlock::new(
            token.clone(),
            command.clone(),
            self.pty_rows,
            self.pty_cols,
        ));
        if self.blocks.len() > BLOCK_LIMIT {
            let excess = self.blocks.len() - BLOCK_LIMIT;
            self.blocks.drain(..excess);
        }
        let entry = CommandHistory {
            command: command.clone(),
            at: now_ms(),
            exit_code: None,
        };
        self.history.push(entry.clone());
        if self.history.len() > MAX_COMMAND_HISTORY {
            let excess = self.history.len() - MAX_COMMAND_HISTORY;
            self.history.drain(..excess);
        }
        record_shared_history_entry(&self.storage, entry);

        self.active_token = Some(token.clone());
        self.remote_foreground_active = false;
        self.leave_history();
        self.set_running(true, command);
        self.persist_terminal_state();
        token
    }

    /// Forgets the Command blocks, as `clear` does.
    pub(crate) fn clear_blocks(&mut self) {
        self.blocks.clear();
        self.persist_terminal_state();
    }

    /// Takes hold of the shell that just started.
    pub(crate) fn attach_shell(&mut self, shell_id: u32, queue: PtyWriteQueue) {
        self.shell_id = Some(shell_id);
        self.pty_write_queue = Some(Arc::new(queue));
    }

    /// Types `bytes` into the shell. A returned queue has to be drained off the UI thread.
    #[must_use]
    pub(crate) fn write(&self, bytes: Vec<u8>) -> Option<Arc<PtyWriteQueue>> {
        if bytes.is_empty() {
            return None;
        }
        #[cfg(test)]
        if let Some(sink) = &self.pty_write_sink {
            sink(&bytes);
        }
        let queue = self.pty_write_queue.as_ref()?;
        queue.enqueue(bytes).then(|| Arc::clone(queue))
    }

    /// Lets go of the current shell before a new one starts, and returns its id so it can be closed.
    /// The new shell goes back to the folder the old one was in, by the `cd` a restored one gets.
    pub(crate) fn forget_shell(&mut self) -> Option<u32> {
        let old_id = self.shell_id.take();
        if old_id.is_some() {
            self.restore_cwd = self.shell_cwd.clone();
            self.pty_write_queue = None;
        }
        self.reset_shell_state();
        self.closed = false;
        self.error = None;
        self.running = false;
        self.show_running = false;
        old_id
    }

    /// What a view keeps only for the shell it reads: the running block and the
    /// output modes the shell left on.
    fn reset_shell_state(&mut self) {
        self.first_command = None;
        self.active_token = None;
        self.remote_foreground_active = false;
        self.replay_bytes_remaining = 0;
        self.alt_screen_filter.reset();
        self.sync_output = false;
        self.emit(Effect::ShellReset);
    }

    /// Takes the folder saved for the next shell without building a `cd` line.
    pub(crate) fn take_restore_cwd(&mut self) -> Option<String> {
        self.restore_cwd.take()
    }

    /// The line typed into a new shell first: a `cd` back to the saved or the old shell's folder.
    /// Native SSH terminals handle their starting folder out of band and never receive a local
    /// `Set-Location` / `cd` line.
    pub(crate) fn take_return_line(&mut self) -> Option<String> {
        let cwd = self.restore_cwd.take()?;
        if self.ssh.is_some() {
            return None;
        }
        Some(change_directory_line(&cwd, cfg!(windows)))
    }

    /// The shell is gone: its unfinished blocks end with no exit status.
    pub(crate) fn shell_exited(&mut self) {
        self.pty_write_queue = None;
        self.reset_shell_state();
        self.closed = true;
        self.leave_fullscreen();
        self.set_running(false, String::new());
        for b in &mut self.blocks {
            if !b.ended {
                b.ended = true;
                b.completed_at_ms = now_ms();
                compact_finished_block(b, self.pty_rows, self.pty_cols);
            }
        }
    }

    /// The shell did not start.
    pub(crate) fn shell_failed_to_start(&mut self, error: String) {
        self.error = Some(error);
        if self.first_command.take().is_some() {
            self.set_running(false, String::new());
            self.active_token = None;
        }
    }

    /// The shell did not take the command of the running block. A block the user stopped before it
    /// ran is not a failure: it shows no error and ends as Ctrl+C ends a running one.
    pub(crate) fn command_failed_to_start(&mut self, error: &oxide_core::Error) {
        self.set_running(false, String::new());
        let token = self.active_token.take();
        if !matches!(error, oxide_core::Error::CommandBlockStopped) {
            self.error = Some(error.to_string());
            return;
        }
        if let Some(block) = self
            .blocks
            .iter_mut()
            .find(|block| Some(&block.token) == token.as_ref())
        {
            block.ended = true;
            block.exit_code = Some(CTRL_C_EXIT);
            block.completed_at_ms = now_ms();
            compact_finished_block(block, self.pty_rows, self.pty_cols);
        }
        self.persist_terminal_state();
    }

    pub(crate) fn persist_terminal_state(&self) {
        let storage = &self.storage;
        let key = self.tab_id.to_string();
        if preferences::restore_session(storage) {
            let blocks: Vec<TerminalSessionBlock> = self
                .blocks
                .iter()
                .rev()
                .take(SESSION_BLOCKS)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|b| {
                    let out = if b.output.len() > SESSION_OUTPUT {
                        let start = b.output.ceil_char_boundary(b.output.len() - SESSION_OUTPUT);
                        b.output[start..].to_string()
                    } else {
                        b.output.clone()
                    };
                    TerminalSessionBlock {
                        command: b.command.clone(),
                        output: out,
                        exit_code: b.exit_code,
                        at: b.at_ms,
                        completed_at: b.completed_at_ms,
                    }
                })
                .collect();
            storage.write(
                &keys::terminal_session(&key),
                &PersistedTerminalSession {
                    cwd: self.shell_cwd.clone(),
                    blocks,
                },
            );
            storage.write(&keys::terminal_history(&key), &self.history);
        }
    }
}
