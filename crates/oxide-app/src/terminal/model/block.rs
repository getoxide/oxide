//! One Command block: what was run, what it printed and how it ended.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use oxide_core::{AltScreenFilter, normalize_vt_sequences};

use super::now_ms;
use super::query::TerminalQueryHandler;
use crate::terminal::agent_icons::{CliAgent, detect_cli_agent, detect_cli_agent_in_output};
use crate::terminal::grid_element::{
    LineShapeCache, TerminalLineCache, first_content_row, has_visible_content, selected_text,
    total_content_rows,
};
use crate::terminal::saved_session::TerminalSessionBlock;
use crate::terminal::ssh::{SshClassification, classify_ssh_command};

pub(super) const OUTPUT_LIMIT: usize = 256 * 1024;
const RUNNING_BLOCK_SCROLLBACK: usize = 4000;
pub(in crate::terminal) const FINISHED_BLOCK_SCROLLBACK: usize = 1000;

#[derive(Clone)]
pub struct CommandBlock {
    pub token: String,
    pub command: String,
    pub output: String,
    pub parser: Arc<std::sync::Mutex<vt100::Parser<TerminalQueryHandler>>>,
    pub exit_code: Option<i32>,
    /// The agent CLI this block ran, known from its command, its process or what it printed.
    pub agent: Option<CliAgent>,
    /// The last window title the command set while it ran.
    pub window_title: Option<String>,
    pub started: bool,
    pub ended: bool,
    pub truncated: bool,
    pub restored: bool,
    pub used_alt_screen: bool,
    pub has_visible_output: bool,
    /// Set when an interactive SSH session exited normally so local history shows a compact summary.
    pub ssh_ended_target: Option<String>,
    pub at_ms: i64,
    pub completed_at_ms: i64,
    pub selection: Option<((u32, u16), (u32, u16))>,
    /// The parser's screen as last drawn; populated for finished blocks and left `None` while running
    /// so rendering reads the live parser without cloning its scrollback buffer every frame.
    pub screen_cache: Option<Rc<RefCell<vt100::Screen>>>,
    /// Whether `has_visible_output`, `start_row`, and `content_rows` need to be recomputed from `parser`.
    pub metrics_dirty: bool,
    /// First logical row with content (0 when scrollback exists or the grid is empty).
    pub start_row: u32,
    /// Content rows of `screen_cache`, counted when it was taken.
    pub content_rows: u32,
    /// Column width the block's screen/parser was last wrapped at.
    pub wrapped_cols: u16,
    /// Where a drag that selects in this block started.
    pub drag_anchor: Rc<Cell<Option<(u32, u16)>>>,
    /// Cell where a plain click on a link started, cleared on drag/move.
    pub link_hint_anchor: Rc<Cell<Option<(u32, u16)>>>,
    /// Last link-hover state observed by `MouseMoveEvent` for this block's grid.
    pub link_hover_state: Rc<Cell<bool>>,
    /// Per-row shaped line cache for 120Hz scrolling of static blocks.
    pub line_cache: LineShapeCache,
}

pub(super) fn nz(v: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(v.max(1)).unwrap_or(std::num::NonZeroU16::MIN)
}

impl CommandBlock {
    pub(in crate::terminal) fn new(token: String, command: String, rows: u16, cols: u16) -> Self {
        Self {
            agent: detect_cli_agent(Some(&command)),
            window_title: None,
            token,
            command,
            output: String::new(),
            parser: Arc::new(std::sync::Mutex::new(vt100::Parser::new_with_callbacks(
                nz(rows.max(4)),
                nz(cols),
                RUNNING_BLOCK_SCROLLBACK,
                TerminalQueryHandler::default(),
            ))),
            exit_code: None,
            started: false,
            ended: false,
            truncated: false,
            restored: false,
            used_alt_screen: false,
            has_visible_output: false,
            ssh_ended_target: None,
            at_ms: now_ms(),
            completed_at_ms: 0,
            selection: None,
            screen_cache: None,
            metrics_dirty: true,
            start_row: 0,
            content_rows: 1,
            wrapped_cols: cols,
            drag_anchor: Rc::new(Cell::new(None)),
            link_hint_anchor: Rc::new(Cell::new(None)),
            link_hover_state: Rc::new(Cell::new(false)),
            line_cache: Rc::new(RefCell::new(TerminalLineCache::default())),
        }
    }

    pub(super) fn from_restored(block: TerminalSessionBlock, rows: u16, cols: u16) -> Self {
        let mut filter = AltScreenFilter::default();
        let split = filter.push(&block.output);
        let (screen, has_visible_output, start_row, content_rows) = if !split.main.is_empty() {
            build_finished_block_screen(&split.main, rows, cols)
        } else {
            let parser = vt100::Parser::new(nz(rows.max(24)), nz(cols), 0);
            (parser.screen().clone(), false, 0, 1)
        };
        let ssh_ended_target = if !has_visible_output {
            match classify_ssh_command(&block.command) {
                SshClassification::Interactive { target } => Some(target),
                _ => None,
            }
        } else {
            None
        };
        let empty_parser =
            vt100::Parser::new_with_callbacks(nz(1), nz(1), 0, TerminalQueryHandler::default());
        Self {
            agent: detect_cli_agent(Some(&block.command))
                .or_else(|| detect_cli_agent_in_output(&block.output)),
            window_title: None,
            token: format!("restored-{}", block.at),
            command: block.command,
            output: split.main,
            parser: Arc::new(std::sync::Mutex::new(empty_parser)),
            exit_code: block.exit_code,
            started: true,
            ended: true,
            truncated: false,
            restored: true,
            used_alt_screen: split.used_alt,
            has_visible_output,
            ssh_ended_target,
            at_ms: block.at,
            completed_at_ms: block.completed_at,
            selection: None,
            screen_cache: Some(Rc::new(RefCell::new(screen))),
            metrics_dirty: false,
            start_row,
            content_rows,
            wrapped_cols: cols,
            drag_anchor: Rc::new(Cell::new(None)),
            link_hint_anchor: Rc::new(Cell::new(None)),
            link_hover_state: Rc::new(Cell::new(false)),
            line_cache: Rc::new(RefCell::new(TerminalLineCache::default())),
        }
    }
}

fn estimate_scrollback_rows(output: &str, cols: u16, min_rows: u16) -> usize {
    let cols = usize::from(cols.max(1));
    let total_lines: usize = output.split('\n').map(|line| (line.len() / cols) + 1).sum();
    total_lines
        .saturating_sub(usize::from(min_rows))
        .min(FINISHED_BLOCK_SCROLLBACK)
}

pub(super) fn build_finished_block_screen(
    output: &str,
    rows: u16,
    cols: u16,
) -> (vt100::Screen, bool, u32, u32) {
    let min_rows = rows.max(24);
    let scrollback = estimate_scrollback_rows(output, cols, min_rows);
    let mut parser = vt100::Parser::new(nz(min_rows), nz(cols), scrollback);
    if !output.is_empty() {
        let normalized = normalize_vt_sequences(output.as_bytes());
        parser.process(&normalized);
    }
    let screen = parser.screen();
    let has_visible = has_visible_content(screen);
    let start_row = first_content_row(screen, false);
    let end_row = total_content_rows(screen, false);
    let content_rows = end_row.saturating_sub(start_row).max(1);
    (screen.clone(), has_visible, start_row, content_rows)
}

pub(in crate::terminal) fn compact_finished_block(block: &mut CommandBlock, rows: u16, cols: u16) {
    if block.output.len() > OUTPUT_LIMIT {
        let cut = block.output.len() - OUTPUT_LIMIT;
        let safe = block.output.ceil_char_boundary(cut);
        block.output.drain(..safe);
        block.truncated = true;
    }
    let (screen, has_visible, start_row, content_rows) = {
        let mut parser = oxide_core::LockExt::lock_recover(&*block.parser);
        let result = if parser.screen().scrollback_len() > FINISHED_BLOCK_SCROLLBACK {
            build_finished_block_screen(&block.output, rows, cols)
        } else {
            let screen = parser.screen();
            let has_visible = has_visible_content(screen);
            let start_row = first_content_row(screen, false);
            let end_row = total_content_rows(screen, false);
            let content_rows = end_row.saturating_sub(start_row).max(1);
            (screen.clone(), has_visible, start_row, content_rows)
        };
        *parser =
            vt100::Parser::new_with_callbacks(nz(1), nz(1), 0, TerminalQueryHandler::default());
        result
    };
    block.screen_cache = Some(Rc::new(RefCell::new(screen)));
    block.metrics_dirty = false;
    block.wrapped_cols = cols;
    block.has_visible_output = has_visible;
    block.start_row = start_row;
    block.content_rows = content_rows;
}

/// Extracts the visible output text of a command block from its VT screen.
pub(in crate::terminal) fn block_output_text(block: &CommandBlock) -> String {
    if !block.has_visible_output {
        return String::new();
    }
    let mut screen = if let Some(cached) = &block.screen_cache {
        cached.borrow().clone()
    } else {
        oxide_core::LockExt::lock_recover(&*block.parser)
            .screen()
            .clone()
    };
    if !has_visible_content(&screen) {
        return String::new();
    }
    let start_row = first_content_row(&screen, false);
    let end_row = total_content_rows(&screen, false);
    if end_row <= start_row {
        return String::new();
    }
    let max_col = screen.size().1.get().saturating_sub(1);
    selected_text(&mut screen, ((start_row, 0), (end_row - 1, max_col)))
        .trim_end_matches('\n')
        .to_string()
}

/// Formats both the command and output of a block for clipboard copy.
pub(in crate::terminal) fn block_command_and_output(block: &CommandBlock) -> String {
    let cmd = block.command.trim_end_matches('\n');
    let out = block_output_text(block);
    match (cmd.is_empty(), out.is_empty()) {
        (true, true) => String::new(),
        (false, true) => cmd.to_string(),
        (true, false) => out,
        (false, false) => format!("{cmd}\n{out}"),
    }
}

pub(in crate::terminal) fn ended_agent_banner(
    agent: Option<CliAgent>,
    finished: bool,
    agent_ran: bool,
    has_visible_output: bool,
) -> Option<CliAgent> {
    agent.filter(|_| finished && agent_ran && !has_visible_output)
}
