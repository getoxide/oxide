//! The shell's output: the block lifecycle it drives, what the running command reports about
//! itself and the Terminal's status.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use oxide_core::{AltScreenFilter, BlockEvent, LockExt as _, pull_request_link};

use super::block::{OUTPUT_LIMIT, build_finished_block_screen, compact_finished_block, nz};
use super::history::update_shared_history_exit_code;
use super::query::{TerminalColors, feed_parser_with_callbacks, only_moves_cursor};
use super::ssh::ActiveSshSession;
use super::{Effect, PullRequestSighting, TerminalModel, is_gh_pr_mutation, now_ms};
use crate::agent_icons::{
    CliAgent, detect_cli_agent, detect_cli_agent_in_output, detect_cli_agent_process, session_name,
};
use crate::grid_element::{has_visible_content, urls_from_row};
use crate::ssh::{
    SSH_TARGET_LIMIT, SshClassification, classify_ssh_command, is_interactive_ssh_programs,
    sanitize_ssh_label, sanitize_ssh_title,
};
use crate::status::{Reports, TerminalStatus};
use crate::tab::RunningProgram;
use oxide_ui::paths::readable_path;

/// Incremental UTF-8 decoder that retains up to 3 trailing incomplete bytes across PTY reads
/// while degrading genuinely invalid sequences to U+FFFD without stalling the stream.
#[derive(Default)]
pub(super) struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub(super) fn reset(&mut self) {
        self.pending.clear();
    }

    pub(super) fn push(&mut self, bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        let owned: Vec<u8>;
        let input = if self.pending.is_empty() {
            bytes
        } else {
            let mut combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(bytes);
            owned = combined;
            &owned
        };

        let mut out = String::with_capacity(input.len());
        let mut remaining = input;
        while !remaining.is_empty() {
            match std::str::from_utf8(remaining) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0
                        && let Ok(valid) = std::str::from_utf8(&remaining[..valid_up_to])
                    {
                        out.push_str(valid);
                    }
                    if let Some(invalid_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        remaining = &remaining[valid_up_to + invalid_len..];
                    } else {
                        self.pending.extend_from_slice(&remaining[valid_up_to..]);
                        break;
                    }
                }
            }
        }
        out
    }
}

/// How much earlier output agent detection looks back over, for a title split across reads.
const AGENT_LOOKBACK: usize = 4096;
/// The most scrollback rows one scan reads.
const LINK_SCAN_ROWS: usize = 500;

impl TerminalModel {
    /// Releases an unterminated synchronized frame and invalidates the live blocks' shaped rows.
    pub(crate) fn flush_sync_output(&mut self) {
        self.sync_output = false;
        {
            let mut parser = self.fullscreen_parser.lock_recover();
            let cb = parser.callbacks_mut();
            // Release the held frame on the parser too, so a later cross-parser handoff
            // snapshots a clean screen instead of inheriting a frame that no longer exists.
            cb.sync_output = false;
            cb.sync_output_bytes = 0;
            cb.sync_screen = None;
            cb.sync_revision = cb.sync_revision.wrapping_add(1);
        }
        for block in &mut self.blocks {
            {
                let mut parser = block.parser.lock_recover();
                let cb = parser.callbacks_mut();
                cb.sync_output = false;
                cb.sync_output_bytes = 0;
                cb.sync_screen = None;
                cb.sync_revision = cb.sync_revision.wrapping_add(1);
            }
            if !block.ended {
                block.screen_cache = None;
                block.metrics_dirty = true;
                block.line_cache.borrow_mut().clear();
            }
        }
    }

    /// Tells whether any parser completed a synchronized frame since the last call, taking the
    /// flag so the view is notified once per frame even when the stream stays synchronized.
    // The view takes the flag when the synchronized-repaint timer lands; the model sets it now.
    #[allow(dead_code)]
    pub(crate) fn take_completed_sync_frame(&mut self) -> bool {
        std::mem::take(&mut self.completed_sync_frame)
    }

    /// Reads what the shell printed and tells what it changed.
    pub(crate) fn process_output(&mut self, bytes: &[u8], colors: TerminalColors) -> bool {
        let suppressing_replay = self.replay_bytes_remaining > 0;
        if suppressing_replay {
            self.replay_bytes_remaining = self.replay_bytes_remaining.saturating_sub(bytes.len());
        }
        let before = self.running_program();
        let was_full_screen = self.is_alternate_screen();
        let force_notify = self.feed(bytes, colors, suppressing_replay);
        if suppressing_replay && self.replay_bytes_remaining == 0 {
            self.flush_sync_output();
        }
        if self.is_alternate_screen() != was_full_screen {
            self.publish_status();
        }
        self.report_running_change(before.as_ref());
        force_notify
    }

    /// Reads what the running command showed since the last scan for links to pull requests.
    pub(crate) fn scan_links(&mut self) {
        self.emit(Effect::LinksScanned);
        let mut links = {
            let mut fs = self.fullscreen_parser.lock_recover();
            std::mem::take(&mut fs.callbacks_mut().pull_request_links)
        };
        if let Some(parser) = self.active_block_parser().map(Arc::clone) {
            let mut parser = parser.lock_recover();
            links.append(&mut parser.callbacks_mut().pull_request_links);
            let kept = parser.screen().scrollback_len();
            // Every row that ever left the screen, so what left since the last scan is known.
            let scrolled = kept.saturating_add(parser.callbacks().dropped_rows);
            // A taller window takes rows back from the scrollback: read it again then.
            let unread = scrolled
                .checked_sub(self.link_scan_rows)
                .unwrap_or(LINK_SCAN_ROWS);
            self.link_scan_rows = scrolled;
            let from = kept.saturating_sub(unread.min(LINK_SCAN_ROWS));
            links.extend(urls_from_row(
                parser.screen_mut(),
                u32::try_from(from).unwrap_or(u32::MAX),
            ));
        }
        {
            let mut fs = self.fullscreen_parser.lock_recover();
            if fs.screen().alternate_screen() {
                links.extend(urls_from_row(fs.screen_mut(), 0));
            }
        }
        for link in links {
            self.sight_link(&link);
        }
    }

    /// Tells of a pull request link the first time the running command shows it. What a remote
    /// shell shows says nothing about this machine's Projects.
    fn sight_link(&mut self, url: &str) {
        if !self.running || self.ssh_session.is_some() || self.ssh.is_some() {
            return;
        }
        if let Some(url) = pull_request_link(url)
            && self.links_sighted.insert(url.clone())
        {
            let since = self.turn_since.unwrap_or(self.command_since);
            self.emit(Effect::PullRequest(PullRequestSighting::Link {
                url,
                since,
            }));
        }
    }

    /// Tells the sidebar row what changed since `before`: the agent CLI, recognised only once a
    /// command started through an alias prints something, or the session it is in.
    fn report_running_change(&mut self, before: Option<&RunningProgram>) {
        let now = self.running_program();
        if self.show_running && now.is_some() && now.as_ref() != before {
            self.emit(Effect::RunningChanged(now));
            // Once recognised as an agent, running alone no longer means working.
            self.publish_status();
        }
    }

    /// A process that is an agent CLI outranks what the output suggested: a session about one
    /// agent may name it in another agent's title.
    ///
    /// `true` when the processes showed that the command is an SSH session.
    pub(crate) fn learn_foreground_programs(
        &mut self,
        token: &str,
        programs: &[String],
        colors: TerminalColors,
    ) -> bool {
        if self.active_token.as_deref() != Some(token) {
            return false;
        }
        let mut entered_ssh = false;
        let found: Vec<CliAgent> = programs
            .iter()
            .filter_map(|program| detect_cli_agent_process(program))
            .collect();
        let before = self.running_program();
        // Two different agents decide nothing.
        if let Some(&first) = found.first()
            && let Some(block) = self.blocks.iter_mut().find(|b| b.token == token)
            && found.iter().all(|&agent| agent == first)
        {
            block.agent = Some(first);
        }
        if self.ssh_session.is_none()
            && matches!(
                classify_ssh_command(&self.running_command),
                SshClassification::NotSsh
            )
            && is_interactive_ssh_programs(programs)
        {
            let target = sanitize_ssh_label(&self.running_command, SSH_TARGET_LIMIT);
            let target = if target.is_empty() {
                "ssh".to_string()
            } else {
                target
            };
            let early_output = self
                .blocks
                .iter()
                .find(|b| b.token == token)
                .map(|b| b.output.clone())
                .unwrap_or_default();
            let started_at = Instant::now();
            if !early_output.is_empty() && !self.is_alternate_screen() {
                self.feed_fullscreen_parser(early_output.as_bytes(), colors, false);
            }
            let (title, used_alt_screen) = {
                let mut fs = self.fullscreen_parser.lock_recover();
                let title = fs
                    .callbacks_mut()
                    .window_title
                    .take()
                    .and_then(|t| sanitize_ssh_title(&t));
                let used_alt_screen = fs.screen().alternate_screen();
                (title, used_alt_screen)
            };
            self.ssh_session = Some(ActiveSshSession {
                target,
                title,
                started_at,
                user_interacted: false,
                used_alt_screen,
            });
            self.ssh_peek_blocks = false;
            self.publish_status();
            entered_ssh = true;
        }
        self.report_running_change(before.as_ref());
        entered_ssh
    }

    /// Applies out-of-band foreground process names pushed by `oxide-remote`, updating agent CLI
    /// recognition immediately without periodic SSH exec probes.
    pub(crate) fn apply_remote_foreground_programs(&mut self, programs: &[String]) {
        let found: Vec<CliAgent> = programs
            .iter()
            .filter_map(|program| detect_cli_agent_process(program))
            .collect();
        let detected = found
            .first()
            .copied()
            .filter(|&first| found.iter().all(|&agent| agent == first));

        let before = self.running_program();
        if self.is_persistent_ssh && self.active_token.is_none() {
            if !programs.is_empty() && !self.remote_foreground_active {
                self.remote_foreground_active = true;
            } else if programs.is_empty() && self.remote_foreground_active {
                self.remote_foreground_active = false;
                if !self.is_alternate_screen() {
                    self.emit(Effect::CommandEnded);
                }
            }
        }
        if let Some(token) = &self.active_token
            && let Some(block) = self.blocks.iter_mut().find(|b| &b.token == token)
            && detected.is_some()
        {
            block.agent = detected;
        }
        self.remote_agent = detected;
        let now = self.running_program();
        if now != before {
            self.emit(Effect::RunningChanged(now));
            self.publish_status();
        }
    }

    /// Applies an out-of-band OSC 7501 status pushed (or replayed on reconnect) by `oxide-remote`.
    pub(crate) fn apply_remote_status(&mut self, status: Option<oxide_core::RemoteTerminalStatus>) {
        let mapped = status.map(|s| match s {
            oxide_core::RemoteTerminalStatus::Working => TerminalStatus::Working,
            oxide_core::RemoteTerminalStatus::NeedsInput => TerminalStatus::NeedsInput,
            oxide_core::RemoteTerminalStatus::Done => TerminalStatus::Done,
            oxide_core::RemoteTerminalStatus::Failed => TerminalStatus::Failed,
        });
        self.remote_status = mapped;
        if !self.running {
            self.outcome = mapped;
        }
        self.publish_status();
    }

    /// What the sidebar row shows while a command runs.
    pub(crate) fn running_program(&self) -> Option<RunningProgram> {
        let block = self
            .active_token
            .as_deref()
            .and_then(|token| self.blocks.iter().find(|b| b.token == token));
        let agent = block.and_then(|b| b.agent).or(self.remote_agent);
        let session = block
            .and_then(|b| b.window_title.as_deref())
            .zip(agent)
            .and_then(|(title, agent)| session_name(agent.id, title));
        let command = self
            .ssh_session
            .as_ref()
            .map_or_else(|| self.running_command.clone(), |ssh| ssh.target.clone());
        if self.running {
            Some(RunningProgram {
                command,
                agent,
                session,
            })
        } else {
            agent.map(|agent| RunningProgram {
                command: if command.is_empty() {
                    agent.name.to_owned()
                } else {
                    command
                },
                agent: Some(agent),
                session,
            })
        }
    }

    /// Reads one chunk of the shell's output. `true` when what it showed must be drawn at once.
    fn feed(&mut self, bytes: &[u8], colors: TerminalColors, suppressing_replay: bool) -> bool {
        let mut force_notify = false;

        let decoded = self.utf8_decoder.push(bytes);
        let events = self.block_parser.push(&decoded);

        for event in events {
            match event {
                BlockEvent::Output(text) => {
                    let has_active_block = self.active_token.as_ref().is_some_and(|token| {
                        self.blocks
                            .iter()
                            .any(|b| &b.token == token && b.started && !b.ended)
                    });
                    if !has_active_block {
                        self.feed_fullscreen_parser(text.as_bytes(), colors, suppressing_replay);
                        // No command is running to report for: don't let reports pile up.
                        self.fullscreen_parser
                            .lock_recover()
                            .callbacks_mut()
                            .reports
                            .clear();
                        continue;
                    }

                    if self.ssh_session.is_some() {
                        self.feed_fullscreen_parser(text.as_bytes(), colors, suppressing_replay);
                        let (raw_title, used_alt) = {
                            let mut fs = self.fullscreen_parser.lock_recover();
                            let raw_title = fs.callbacks_mut().window_title.take();
                            let used_alt = fs.screen().alternate_screen();
                            (raw_title, used_alt)
                        };
                        let ssh_title = raw_title.as_deref().and_then(sanitize_ssh_title);
                        if let Some(ssh) = &mut self.ssh_session {
                            if let Some(title) = ssh_title {
                                ssh.title = Some(title);
                            }
                            if used_alt {
                                ssh.used_alt_screen = true;
                            }
                        }
                        let mut running_changed = false;
                        if let Some(token) = &self.active_token
                            && let Some(block) = self.blocks.iter_mut().find(|b| &b.token == token)
                            && block.started
                            && !block.ended
                        {
                            if let Some(title) = raw_title {
                                running_changed |= block.window_title.as_ref() != Some(&title);
                                block.window_title = Some(title);
                            }
                            if used_alt {
                                block.used_alt_screen = true;
                            }
                            if text.len() >= OUTPUT_LIMIT {
                                let start = text.ceil_char_boundary(text.len() - OUTPUT_LIMIT);
                                block.output.clear();
                                block.output.push_str(&text[start..]);
                                block.truncated = true;
                            } else {
                                block.output.push_str(&text);
                                if block.output.len() > OUTPUT_LIMIT * 2 {
                                    let cut = block.output.len() - OUTPUT_LIMIT;
                                    let safe = block.output.ceil_char_boundary(cut);
                                    block.output.drain(..safe);
                                    block.truncated = true;
                                }
                            }
                            if block.agent.is_none()
                                && !block.truncated
                                && block.output.len() < 64 * 1024
                            {
                                let from = block.output.floor_char_boundary(
                                    block
                                        .output
                                        .len()
                                        .saturating_sub(text.len() + AGENT_LOOKBACK),
                                );
                                block.agent = detect_cli_agent_in_output(&block.output[from..]);
                                running_changed |= block.agent.is_some();
                            }
                        }
                        self.apply_reports();
                        if running_changed && self.running {
                            self.emit(Effect::RunningChanged(self.running_program()));
                        }
                        continue;
                    }

                    let split = self.alt_screen_filter.push(&text);
                    if !split.alt.is_empty() {
                        self.feed_fullscreen_parser(
                            split.alt.as_bytes(),
                            colors,
                            suppressing_replay,
                        );
                    }
                    let alt_title = self
                        .fullscreen_parser
                        .lock_recover()
                        .callbacks_mut()
                        .window_title
                        .take();

                    let mut pending_replies = Vec::new();
                    let mut next_sync = self.sync_output;
                    let mut completed_sync_frame = false;
                    if let Some(token) = &self.active_token
                        && let Some(block) = self.blocks.iter_mut().find(|b| &b.token == token)
                        && block.started
                        && !block.ended
                    {
                        if let Some(title) = alt_title {
                            block.window_title = Some(title);
                        }
                        if split.used_alt {
                            block.used_alt_screen = true;
                            if block.agent.is_none() {
                                block.agent = detect_cli_agent_in_output(&split.alt);
                            }
                        }
                        if !split.main.is_empty() {
                            let (replies, sync_out, has_visible, completed) = {
                                let mut parser = block.parser.lock_recover();
                                let outcome = feed_parser_with_callbacks(
                                    &mut parser,
                                    split.main.as_bytes(),
                                    colors,
                                    next_sync,
                                );
                                let (replies, sync_out) = (outcome.replies, outcome.sync_output);
                                let completed = outcome.completed_sync_frame;
                                let clears_screen = split.main.contains("\x1b[2J")
                                    || split.main.contains("\x1b[J")
                                    || split.main.contains("\x1b[0J")
                                    || split.main.contains("\x1b[1J")
                                    || split.main.contains("\x1b[3J")
                                    || split.main.contains("\x1bc");
                                let has_visible = if block.metrics_dirty
                                    && block.has_visible_output
                                    && !clears_screen
                                {
                                    true
                                } else {
                                    has_visible_content(parser.screen())
                                };
                                if let Some(title) = parser.callbacks_mut().window_title.take() {
                                    block.window_title = Some(title);
                                }
                                (replies, sync_out, has_visible, completed)
                            };
                            pending_replies = replies;
                            next_sync = sync_out;
                            completed_sync_frame = completed;
                            block.has_visible_output = has_visible;
                            block.screen_cache = None;
                            block.metrics_dirty = true;
                            if !only_moves_cursor(split.main.as_bytes()) {
                                block.line_cache.borrow_mut().clear();
                            }
                            if split.main.len() >= OUTPUT_LIMIT {
                                let start = split
                                    .main
                                    .ceil_char_boundary(split.main.len() - OUTPUT_LIMIT);
                                block.output.clear();
                                block.output.push_str(&split.main[start..]);
                                block.truncated = true;
                            } else {
                                block.output.push_str(&split.main);
                                if block.output.len() > OUTPUT_LIMIT * 2 {
                                    let cut = block.output.len() - OUTPUT_LIMIT;
                                    let safe = block.output.ceil_char_boundary(cut);
                                    block.output.drain(..safe);
                                    block.truncated = true;
                                }
                            }
                            // Scans the new output with the end of what came before, so a title or a
                            // mark split across two reads is still found.
                            if block.agent.is_none()
                                && !block.truncated
                                && block.output.len() < 64 * 1024
                            {
                                let from = block.output.floor_char_boundary(
                                    block
                                        .output
                                        .len()
                                        .saturating_sub(split.main.len() + AGENT_LOOKBACK),
                                );
                                block.agent = detect_cli_agent_in_output(&block.output[from..]);
                            }
                        }
                    }
                    self.sync_output = next_sync;
                    if completed_sync_frame {
                        self.completed_sync_frame = true;
                    }
                    if !pending_replies.is_empty() {
                        self.emit(Effect::Write(pending_replies));
                    }
                    self.apply_reports();
                    self.apply_clipboard_writes();
                }
                BlockEvent::CondaEnv(env) => {
                    if self.conda_env != env {
                        self.conda_env = env;
                        force_notify = true;
                    }
                }
                BlockEvent::Start { token } => {
                    self.alt_screen_filter.reset();
                    self.reset_fullscreen_parser();
                    if self.active_token.as_deref() == Some(token.as_str())
                        && let Some(block) = self.blocks.iter_mut().find(|b| b.token == token)
                    {
                        block.started = true;
                        block.at_ms = now_ms();
                    }
                }
                BlockEvent::End {
                    token,
                    exit_code,
                    cwd,
                } => {
                    if self.active_token.as_deref() == Some(token.as_str()) {
                        force_notify = true;
                        self.scan_links();
                        let mut finished_command: Option<String> = None;
                        let ended_ssh = self.ssh_session.take();
                        self.ssh_peek_blocks = false;
                        self.cancel_active_ssh_upload();
                        if let Some(block) = self.blocks.iter_mut().find(|b| b.token == token) {
                            block.ended = true;
                            block.exit_code = Some(exit_code);
                            if block.agent.is_none() {
                                block.agent = detect_cli_agent_in_output(&block.output);
                            }
                            block.completed_at_ms = now_ms();
                            if let Some(ssh) = ended_ssh {
                                const WINDOWS_CTRL_C_EXIT: i32 = -1073741510;
                                let ctrl_c_exit = matches!(exit_code, 130 | WINDOWS_CTRL_C_EXIT);
                                let sustained = ssh.used_alt_screen
                                    || ssh.user_interacted
                                    || ssh.started_at.elapsed() >= Duration::from_secs(3);
                                let quick_failure = exit_code != 0 && !ctrl_c_exit && !sustained;
                                if quick_failure {
                                    let mut filter = AltScreenFilter::default();
                                    let split = filter.push(&block.output);
                                    let (screen, has_visible, start_row, content_rows) =
                                        if !split.main.is_empty() {
                                            build_finished_block_screen(
                                                &split.main,
                                                self.pty_rows,
                                                self.pty_cols,
                                            )
                                        } else {
                                            let parser = vt100::Parser::new(
                                                nz(self.pty_rows.max(24)),
                                                nz(self.pty_cols),
                                                0,
                                            );
                                            (parser.screen().clone(), false, 0, 1)
                                        };
                                    block.output = split.main;
                                    block.screen_cache = Some(Rc::new(RefCell::new(screen)));
                                    block.metrics_dirty = false;
                                    block.has_visible_output = has_visible;
                                    block.start_row = start_row;
                                    block.content_rows = content_rows;
                                    block.wrapped_cols = self.pty_cols;
                                } else {
                                    block.output.clear();
                                    block.has_visible_output = false;
                                    block.ssh_ended_target = Some(ssh.target);
                                    block.screen_cache = Some(Rc::new(RefCell::new(
                                        vt100::Parser::new(nz(1), nz(1), 0).screen().clone(),
                                    )));
                                    block.metrics_dirty = false;
                                }
                            } else {
                                compact_finished_block(block, self.pty_rows, self.pty_cols);
                            }
                            finished_command = Some(block.command.clone());
                        }
                        if !cwd.is_empty() {
                            self.shell_cwd = Some(cwd.clone());
                            self.cwd = readable_path(&cwd);
                        }
                        if let Some(last) = self.history.last_mut() {
                            last.exit_code = Some(exit_code);
                            if finished_command.is_none() {
                                finished_command = Some(last.command.clone());
                            }
                            update_shared_history_exit_code(
                                &self.storage,
                                last.at,
                                &last.command,
                                exit_code,
                            );
                        }
                        self.flush_sync_output();
                        self.active_token = None;
                        self.alt_screen_filter.reset();
                        self.leave_fullscreen();
                        self.outcome = TerminalStatus::of_exit(exit_code);
                        self.set_running(false, String::new());
                        self.persist_terminal_state();
                        if exit_code == 0
                            && finished_command.as_deref().is_some_and(is_gh_pr_mutation)
                        {
                            self.emit(Effect::GhPrCommandFinished);
                        }
                    }
                }
            }
        }
        force_notify
    }

    /// Takes the status reports the running block's output carried, in either screen.
    fn apply_reports(&mut self) {
        let mut reports = {
            let mut fs = self.fullscreen_parser.lock_recover();
            std::mem::take(&mut fs.callbacks_mut().reports)
        };
        if let Some(parser) = self.active_block_parser() {
            let mut parser = parser.lock_recover();
            reports.append(&mut parser.callbacks_mut().reports);
        }
        for report in reports {
            let was_open = self.reports.turn_open();
            self.reports.apply(report);
            match (was_open, self.reports.turn_open()) {
                (false, true) => self.turn_since = Some(SystemTime::now()),
                (true, false) => {
                    // What the turn showed is told before its end.
                    self.scan_links();
                    if self.ssh_session.is_none()
                        && self.ssh.is_none()
                        && let Some(since) = self.turn_since
                    {
                        self.emit(Effect::PullRequest(PullRequestSighting::TurnEnded {
                            since,
                        }));
                    }
                }
                _ => {}
            }
            // One at a time: a turn may start and end within one read.
            self.publish_status();
        }
    }

    /// Emits the Terminal's status when it changed. A program that reports is believed; an agent
    /// CLI that reports nothing is not "working" just because it is open.
    pub(crate) fn publish_status(&mut self) {
        let status = if !self.running {
            self.remote_status.or(self.outcome)
        } else if self.reports.heard() {
            self.reports.status()
        } else if let Some(remote_status) = self.remote_status {
            Some(remote_status)
        } else {
            let agent = self.running_program().and_then(|program| program.agent);
            let quiet_ssh = self.ssh_session.is_some();
            // An editor, pager or multiplexer on a screen of its own is waiting for the user.
            let full_screen = self.is_alternate_screen();
            (self.show_running && agent.is_none() && !quiet_ssh && !full_screen)
                .then_some(TerminalStatus::Working)
        };
        if status != self.status {
            self.status = status;
            self.emit(Effect::StatusChanged(status));
        }
    }

    pub(crate) fn set_running(&mut self, running: bool, command: String) {
        self.running = running;
        self.running_command = command;
        if !running {
            self.ssh_session = None;
            self.ssh_peek_blocks = false;
            self.cancel_active_ssh_upload();
            self.show_running = false;
            self.emit(Effect::CommandEnded);
            self.emit(Effect::RunningChanged(None));
            self.publish_status();
            return;
        }
        self.reports = Reports::default();
        self.remote_status = None;
        self.command_since = SystemTime::now();
        self.turn_since = None;
        self.links_sighted.clear();
        self.link_scan_rows = 0;
        self.outcome = None;
        self.publish_status();
        let ssh_kind = classify_ssh_command(&self.running_command);
        if let SshClassification::Interactive { target } = ssh_kind {
            self.reset_fullscreen_parser();
            self.ssh_session = Some(ActiveSshSession {
                target,
                title: None,
                started_at: Instant::now(),
                user_interacted: false,
                used_alt_screen: false,
            });
            self.ssh_peek_blocks = false;
        } else {
            self.ssh_session = None;
            self.ssh_peek_blocks = false;
            self.cancel_active_ssh_upload();
        }
        // A command line that names the agent or SSH needs no look at its processes.
        let probe = detect_cli_agent(Some(&self.running_command)).is_none()
            && matches!(
                classify_ssh_command(&self.running_command),
                SshClassification::NotSsh
            );
        self.emit(Effect::CommandStarted { probe });
    }

    /// The command has run long enough for the sidebar row and the status to say so.
    pub(crate) fn show_running_command(&mut self) -> bool {
        if !self.running {
            return false;
        }
        self.show_running = true;
        self.emit(Effect::RunningChanged(self.running_program()));
        self.publish_status();
        true
    }
}
