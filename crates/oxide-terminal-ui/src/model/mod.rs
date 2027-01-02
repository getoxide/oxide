//! The Terminal session's model: the state of one Terminal and the rules that change it, with no
//! window. The view owns it, calls it on input and output, and applies the [`Effect`]s it asks
//! for; drawing, focus, scrolling and selection stay in the view (ADR-0036).

mod block;
mod history;
mod keys;
mod lifecycle;
mod output;
mod query;
mod screens;
mod ssh;
mod write_queue;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::agent_icons::CliAgent;
use oxide_core::{
    AltScreenFilter, BlockParser, BranchChoice, TerminalBranch, TerminalPlace, TerminalSshHost,
};

pub use block::CommandBlock;
#[cfg(test)]
pub(super) use block::{FINISHED_BLOCK_SCROLLBACK, compact_finished_block};
pub(super) use block::{block_command_and_output, block_output_text, ended_agent_banner};
#[cfg(test)]
pub(super) use history::{load_shared_history, record_shared_history_entry};
pub(super) use keys::{encode_pty_paste, translate_pty_key};
#[cfg(test)]
pub(super) use query::SYNC_OUTPUT_MAX_BYTES;
pub use query::TerminalQueryHandler;
pub(super) use query::{KITTY_DISAMBIGUATE, TerminalColors};

/// The screen a live parser should render: synchronized output reads the complete frame captured
/// at `CSI ?2026h`, while ordinary output reads the parser's mutable screen.
pub(super) fn visible_screen(parser: &vt100::Parser<TerminalQueryHandler>) -> &vt100::Screen {
    parser
        .callbacks()
        .sync_screen
        .as_ref()
        .unwrap_or_else(|| parser.screen())
}
#[cfg(test)]
pub(super) use query::{OSC52_MAX_DECODED_BYTES, decode_osc52_clipboard};
pub(super) use screens::Resize;
pub use ssh::SshUploadStatusSnapshot;
use ssh::{ActiveSshSession, ActiveSshUpload};
pub(super) use write_queue::PtyWriteQueue;

use crate::history::CommandHistory;
use crate::saved_session::TerminalSession as PersistedTerminalSession;
use crate::status::{Reports, TerminalStatus};
use crate::tab::RunningProgram;
use oxide_ui::paths::readable_path;
use oxide_ui::preferences;
use oxide_ui::storage::UiStorage;

#[cfg(test)]
type PtyWriteSink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// What the running command showed that may mean the user just opened a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestSighting {
    /// A link to a pull request appeared; `since` is when the command or agent turn started.
    Link { url: String, since: SystemTime },
    /// An agent that reports its status ended the turn that started at `since`.
    TurnEnded { since: SystemTime },
}

/// What the model asks of the view, in the order it happened.
pub(super) enum Effect {
    /// Bytes for the shell: replies to a program's queries and focus reports.
    Write(Vec<u8>),
    CopyToClipboard(String),
    StatusChanged(Option<TerminalStatus>),
    RunningChanged(Option<RunningProgram>),
    PullRequest(PullRequestSighting),
    GhPrCommandFinished,
    SshUploadChanged,
    /// The upload was cancelled: stop following it.
    SshUploadCancelled,
    /// A command started: show it as running if it lasts, and with `probe` look for its
    /// processes.
    CommandStarted {
        probe: bool,
    },
    CommandEnded,
    /// What the view kept for the shell it read no longer applies.
    ShellReset,
    /// The full-screen parser was replaced.
    FullscreenReset,
    /// A full-screen mode a command left on was closed.
    LeftFullscreen,
    /// The primary screen's scrollback grew by this many rows.
    ScrollbackGrew(usize),
    /// The running command was just read for links.
    LinksScanned,
}

pub(super) struct TerminalModel {
    pub(super) tab_id: u32,
    pub(super) project_id: Option<u32>,
    pub(super) storage: UiStorage,
    pub(super) shell_id: Option<u32>,
    pty_write_queue: Option<Arc<PtyWriteQueue>>,
    #[cfg(test)]
    pub(super) pty_write_sink: Option<PtyWriteSink>,
    pub(super) ssh_session: Option<ActiveSshSession>,
    pub(super) ssh: Option<TerminalSshHost>,
    pub(super) is_persistent_ssh: bool,
    pub(super) remote_foreground_active: bool,
    pub(super) replay_bytes_remaining: usize,
    pub(super) remote_agent: Option<CliAgent>,
    pub(super) remote_status: Option<TerminalStatus>,
    pub(super) ssh_peek_blocks: bool,
    pub(super) ssh_upload: Option<ActiveSshUpload>,
    pub(super) ssh_upload_error: Option<String>,
    /// The folder as shown.
    pub(super) cwd: String,
    pub(super) shell_cwd: Option<String>,
    restore_cwd: Option<String>,
    pub(super) blocks: Vec<CommandBlock>,
    pub(super) history: Vec<CommandHistory>,
    history_cursor: Option<usize>,
    history_draft: Option<String>,
    pub(super) active_token: Option<String>,
    pub(super) running: bool,
    pub(super) show_running: bool,
    pub(super) running_command: String,
    /// What the running command reported about itself.
    reports: Reports,
    /// What the last command left behind.
    outcome: Option<TerminalStatus>,
    /// The status last emitted, so one the user has seen is not told again.
    status: Option<TerminalStatus>,
    pub(super) closed: bool,
    pub(super) error: Option<String>,
    pub(super) branch: Option<TerminalBranch>,
    pub(super) branch_choices: Vec<BranchChoice>,
    pub(super) branch_loading: bool,
    pub(super) branch_error: Option<String>,
    pub(super) conda_env: Option<String>,
    pub(super) fullscreen_parser: Arc<Mutex<vt100::Parser<TerminalQueryHandler>>>,
    /// An empty screen the size of the PTY, which the measuring grid compares its cells against.
    pub(super) pty_screen: Rc<RefCell<vt100::Screen>>,
    pub(super) pty_rows: u16,
    pub(super) pty_cols: u16,
    utf8_decoder: output::Utf8Decoder,
    block_parser: BlockParser,
    alt_screen_filter: AltScreenFilter,
    pub(super) sync_output: bool,
    /// Set when any parser completed a synchronized frame since the last
    /// [`TerminalModel::take_completed_sync_frame`].
    pub(super) completed_sync_frame: bool,
    /// When the running command started, and the agent turn in it, for telling a new pull
    /// request from an older one.
    command_since: SystemTime,
    turn_since: Option<SystemTime>,
    /// The pull request links the running command already showed.
    links_sighted: HashSet<String>,
    /// The rows that had left the running block's screen at the last scan for links.
    link_scan_rows: usize,
    effects: Vec<Effect>,
}

impl TerminalModel {
    /// Restores what the Terminal `tab_id` had, when session restore is on. A new shell starts
    /// in the saved folder, else in `start_folder`.
    pub(super) fn new(
        storage: UiStorage,
        tab_id: u32,
        project_id: Option<u32>,
        root_path: Option<&str>,
        start_folder: Option<String>,
    ) -> Self {
        let tab_key = tab_id.to_string();
        let restored = if preferences::restore_session(&storage) {
            storage.read::<PersistedTerminalSession>(&oxide_ui::storage::keys::terminal_session(
                &tab_key,
            ))
        } else {
            None
        };
        let history = history::initial_history(&storage, &tab_key, restored.as_ref());

        let pty_rows = 24;
        let pty_cols = 80;
        let blocks = restored
            .as_ref()
            .map(|r| {
                r.blocks
                    .iter()
                    .cloned()
                    .map(|b| CommandBlock::from_restored(b, pty_rows, pty_cols))
                    .collect()
            })
            .unwrap_or_default();
        let restored_cwd = restored.and_then(|r| r.cwd).or(start_folder);
        let initial_cwd = restored_cwd.as_deref().or(root_path).unwrap_or("~");

        Self {
            tab_id,
            project_id,
            storage,
            shell_id: None,
            pty_write_queue: None,
            #[cfg(test)]
            pty_write_sink: None,
            ssh_session: None,
            ssh: None,
            is_persistent_ssh: false,
            remote_foreground_active: false,
            replay_bytes_remaining: 0,
            remote_agent: None,
            remote_status: None,
            ssh_peek_blocks: false,
            ssh_upload: None,
            ssh_upload_error: None,
            cwd: readable_path(initial_cwd),
            shell_cwd: restored_cwd.clone(),
            restore_cwd: restored_cwd,
            blocks,
            history,
            history_cursor: None,
            history_draft: None,
            active_token: None,
            running: false,
            show_running: false,
            running_command: String::new(),
            reports: Reports::default(),
            outcome: None,
            status: None,
            closed: false,
            error: None,
            branch: None,
            branch_choices: Vec::new(),
            branch_loading: false,
            branch_error: None,
            conda_env: None,
            fullscreen_parser: Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
                block::nz(pty_rows),
                block::nz(pty_cols),
                screens::FULLSCREEN_SCROLLBACK_LINES,
                TerminalQueryHandler::default(),
            ))),
            pty_screen: Rc::new(RefCell::new(
                vt100::Parser::new(block::nz(pty_rows), block::nz(pty_cols), 0)
                    .screen()
                    .clone(),
            )),
            pty_rows,
            pty_cols,
            utf8_decoder: output::Utf8Decoder::default(),
            block_parser: BlockParser::default(),
            alt_screen_filter: AltScreenFilter::default(),
            sync_output: false,
            completed_sync_frame: false,
            command_since: SystemTime::now(),
            turn_since: None,
            links_sighted: HashSet::new(),
            link_scan_rows: 0,
            effects: Vec::new(),
        }
    }

    fn emit(&mut self, effect: Effect) {
        self.effects.push(effect);
    }

    pub(super) fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// The shell moved to another folder.
    pub(super) fn enter_place(&mut self, place: &TerminalPlace) {
        self.cwd = readable_path(&place.folder);
        self.shell_cwd = Some(place.folder.clone());
    }

    /// The branches of the repository that match what is typed in the branch list's filter.
    pub(super) fn filtered_branch_choices(&self, filter: &str) -> Vec<BranchChoice> {
        let query = filter.trim().to_ascii_lowercase();
        self.branch_choices
            .iter()
            .filter(|c| query.is_empty() || c.name.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect()
    }
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

fn is_gh_pr_mutation(command: &str) -> bool {
    const MUTATING_SUBCOMMANDS: &[&str] = &[
        "create", "merge", "close", "reopen", "ready", "edit", "review",
    ];

    command
        .split(['\n', ';', '|', '&'])
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .any(|segment| {
            let mut tokens = segment.split_whitespace().peekable();
            while let Some(tok) = tokens.peek().copied() {
                if tok == "env" || tok == "sudo" || tok.contains('=') {
                    tokens.next();
                } else {
                    break;
                }
            }
            let Some(bin) = tokens.next() else {
                return false;
            };
            let bin_name = bin.rsplit('/').next().unwrap_or(bin);
            if bin_name != "gh" {
                return false;
            }
            matches!(tokens.next(), Some("pr"))
                && matches!(tokens.next(), Some(sub) if MUTATING_SUBCOMMANDS.contains(&sub))
        })
}
