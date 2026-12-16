//! Retained per-tab [`TerminalSessionView`] entity owning PTY streaming, Command blocks,
//! alternate-screen TUI mode, history/completion, branch chip, and drag-and-drop.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::storage::UiStorage;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Copy as InputCopy, Enter as InputEnter, Escape as InputEscape, IndentInline, Input, InputEvent,
    InputState, MoveDown, MoveRight, MoveUp, OutdentInline, Paste as InputPaste, Position,
    SelectToEndOfLine, SelectToStartOfLine, Textarea, TextareaState,
};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, InteractiveElementExt as _, Sizable as _,
    StyledExt as _, h_flex, scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, AnyWindowHandle, App, AppContext as _, AsyncApp, ClipboardEntry,
    ClipboardItem, Context, Div, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable as _,
    FontWeight, Hsla, Image, ImageFormat, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement as _, Render, Rgba, ScrollEvent, ScrollHandle,
    Stateful, StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, anchored, deferred, div, img, point, prelude::FluentBuilder as _,
    px,
};
use oxide_core::{
    BranchChoice, LockExt as _, SshUploadCancel, SshUploadItem, SshUploadProgress, TerminalBranch,
    TerminalPlace, diag, pull_request_link,
};

use super::agent_icons::{
    CliAgent, detect_cli_agent, detect_cli_agent_in_output, detect_cli_agent_process, session_name,
};
use super::block_parser::{
    AltScreenFilter, BlockEvent, BlockParser, CommandHistory, history_matches,
    normalize_vt_sequences,
};
use super::branch_chip::{
    BranchBadgeKind, BranchTone, branch_chip_view, checks_remote, choice_state,
};

#[derive(Clone, Copy)]
enum ScrollTarget {
    Fullscreen,
    Inline,
}

#[derive(Clone, Debug)]
struct TerminalLinkHint {
    target: TerminalLinkTarget,
    display: String,
    resolved_path: Option<PathBuf>,
    position: gpui_kit::Point<gpui_kit::Pixels>,
}
use super::completion_menu::CompletionMenu;
use super::grid_element::{
    DragViewportGeometry, LineShapeCache, MouseTrackState, Osc8Tracker, TerminalGridElement,
    TerminalGridScroll, TerminalLineCache, TerminalLinkTarget, TerminalMouseKind,
    TerminalMouseTrack, encode_mouse_event, first_content_row, fullscreen_scroll_window,
    has_visible_content, selected_text, selection_autoscroll_speed_px_per_sec,
    terminal_cell_line_height, total_content_rows, urls_from_row,
};
use super::history_modal::{TerminalHistoryModal, deduplicate_history};
use super::sidebar_entries::readable_path;
use super::ssh::{
    SSH_TARGET_LIMIT, SshClassification, classify_ssh_command, is_interactive_ssh_programs,
    sanitize_ssh_label, sanitize_ssh_title,
};
use super::status::{self, Report, Reports, TerminalStatus};
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, bridge_byte_channel_until_end, bridge_channel, run_core};
use crate::editor::files_view::DraggedFilePath;
use crate::shared::github_link_drag::DraggedGithubLink;
use crate::shared::menu::context_menu_item;
use crate::shared::smooth_scroll::SmoothPixelEase;
use crate::shortcuts::{
    ParsedShortcut, ShortcutActionId, ShortcutsGlobal, SwitchTerminalBranch, TERMINAL_CONTEXT,
    TerminalTab, TerminalTabPrev,
};
use crate::storage::keys;
use crate::theme::{OxidePalette, OxideTheme, mix_hsla};
use crate::workspace::model::RunningProgram;
use crate::workspace::session::{
    SESSION_BLOCKS, SESSION_OUTPUT, TerminalSession as PersistedTerminalSession,
    TerminalSessionBlock, restore_session_enabled,
};

/// Above this many branches the branch menu gets a filter field.
const BRANCH_FILTER_FROM: usize = 8;
const OUTPUT_LIMIT: usize = 256 * 1024;
const RUNNING_BLOCK_SCROLLBACK: usize = 4000;
const FINISHED_BLOCK_SCROLLBACK: usize = 1000;
const REWRAP_DEBOUNCE: Duration = Duration::from_millis(120);
const REMOTE_CHECK_INTERVAL: Duration = Duration::from_secs(300);
const RUNNING_INDICATOR_DELAY: Duration = Duration::from_millis(250);
/// How much earlier output agent detection looks back over, for a title split across reads.
const AGENT_LOOKBACK: usize = 4096;
/// How much of a window title is kept: a program may print one of any length (ADR-0016).
const WINDOW_TITLE_LIMIT: usize = 1024;
/// When a command's processes are looked at again, for an agent a script takes a while to start.
const AGENT_PROCESS_RECHECK: Duration = Duration::from_secs(2);

type PlaceChangeCallback = Arc<dyn Fn(TerminalPlace, &mut App)>;
type RunningChangeCallback = Arc<dyn Fn(Option<RunningProgram>, &mut App)>;

type ShellStartCallback = Arc<dyn Fn(u32, &mut App)>;
type PtyWriteSink = Arc<dyn Fn(&[u8]) + Send + Sync>;
type PtyResizeSink = Arc<dyn Fn(u16, u16) + Send + Sync>;

#[derive(Debug, Clone)]
struct ActiveSshSession {
    target: String,
    title: Option<String>,
    started_at: Instant,
    user_interacted: bool,
    used_alt_screen: bool,
}

struct ActiveSshUpload {
    cancel: SshUploadCancel,
    progress: Option<SshUploadProgress>,
    file_count: usize,
    first_file_name: String,
    _task: Task<()>,
}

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

fn nz(v: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(v.max(1)).unwrap_or(std::num::NonZeroU16::MIN)
}

impl CommandBlock {
    fn new(token: String, command: String, rows: u16, cols: u16) -> Self {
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

    fn from_restored(block: TerminalSessionBlock, rows: u16, cols: u16) -> Self {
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

fn build_finished_block_screen(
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

fn compact_finished_block(block: &mut CommandBlock, rows: u16, cols: u16) {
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
fn block_output_text(block: &CommandBlock) -> String {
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
fn block_command_and_output(block: &CommandBlock) -> String {
    let cmd = block.command.trim_end_matches('\n');
    let out = block_output_text(block);
    match (cmd.is_empty(), out.is_empty()) {
        (true, true) => String::new(),
        (false, true) => cmd.to_string(),
        (true, false) => out,
        (false, false) => format!("{cmd}\n{out}"),
    }
}

/// Puts `value` in the command line with the caret after it, where typing goes on (`set_value`
/// alone leaves a multi-line editor's caret at the start).
fn set_command_line(
    input: &mut TextareaState,
    value: impl Into<String>,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let value = value.into();
    // Columns count characters; one past the end is clamped to it.
    let line = u32::try_from(value.matches('\n').count()).unwrap_or(u32::MAX);
    let col = u32::try_from(
        value
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count(),
    )
    .unwrap_or(u32::MAX);
    input.set_value(value, window, cx);
    input.set_cursor_position(Position::new(line, col), window, cx);
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

fn change_directory_line(cwd: &str, windows: bool) -> String {
    if windows {
        format!(" Set-Location -LiteralPath '{}'\r", cwd.replace('\'', "''"))
    } else {
        format!(" cd -- '{}' 2>/dev/null\n", cwd.replace('\'', "'\\''"))
    }
}

fn quote_shell_path(path: &std::path::Path, windows: bool) -> String {
    let raw = path.to_string_lossy();
    if windows {
        format!("'{}'", raw.replace('\'', "''"))
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

fn hsla_to_rgb8(color: Hsla) -> (u8, u8, u8) {
    let rgb: Rgba = color.to_rgb();
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (to_u8(rgb.r), to_u8(rgb.g), to_u8(rgb.b))
}

const OSC52_MAX_DECODED_BYTES: usize = 1024 * 1024;
const OSC52_MAX_BASE64_BYTES: usize = (OSC52_MAX_DECODED_BYTES / 3 + 1) * 4;
const PTY_PASTE_CHUNK_BYTES: usize = 4096;

/// Decodes a write-only OSC 52 base64 payload, enforcing UTF-8 and a 1 MiB decoded size cap.
fn decode_osc52_clipboard(data: &[u8]) -> Option<String> {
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
const KITTY_DISAMBIGUATE: u8 = 0b00001;
/// Bitmask of Kitty keyboard protocol flags implemented by Oxide.
const KITTY_SUPPORTED_FLAGS: u8 = KITTY_DISAMBIGUATE;
/// Upper bound on each screen's Kitty keyboard stack so a misbehaving program cannot grow it
/// unboundedly.
const KITTY_STACK_LIMIT: usize = 32;

/// Separate Kitty keyboard progressive-enhancement stacks for the main and alternate screens.
#[derive(Default)]
pub(crate) struct KittyKeyboardStack {
    main: Vec<u8>,
    alt: Vec<u8>,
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

    pub(crate) fn flags(&self, alt_screen: bool) -> u8 {
        self.stack(alt_screen).last().copied().unwrap_or(0)
    }

    fn any_active(&self) -> bool {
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

    fn clear(&mut self) {
        self.main.clear();
        self.alt.clear();
    }

    fn clear_alt(&mut self) {
        self.alt.clear();
    }

    fn clear_screen(&mut self, alt_screen: bool) {
        self.stack_mut(alt_screen).clear();
    }
}

#[derive(Default)]
pub struct TerminalQueryHandler {
    replies: Vec<u8>,
    sync_output: bool,
    pub(crate) focus_reporting: bool,
    pub(crate) kitty_keyboard: KittyKeyboardStack,
    fg_rgb: (u8, u8, u8),
    bg_rgb: (u8, u8, u8),
    window_title: Option<String>,
    /// OSC 7501 reports not yet taken by the view.
    reports: Vec<Report>,
    /// Decoded write-only OSC 52 clipboard payload not yet applied by the view.
    pending_clipboard: Option<String>,
    osc8: Osc8Tracker,
    /// Links to pull requests that clickable text hides, not yet taken by the view.
    pull_request_links: Vec<String>,
    /// Rows of the main screen a full scrollback has dropped, so they are still counted.
    dropped_rows: usize,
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
                        Some(2026) => self.sync_output = enable,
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

/// The view's [`TerminalStatus`] changed.
pub struct TerminalStatusChanged(pub Option<TerminalStatus>);

impl EventEmitter<TerminalStatusChanged> for TerminalSessionView {}

/// A `gh pr` mutating command (such as `gh pr create` or `gh pr merge`) finished with exit code 0.
pub struct GhPrCommandFinished {
    pub project_id: Option<u32>,
}

impl EventEmitter<GhPrCommandFinished> for TerminalSessionView {}

/// What the running command showed that may mean the user just opened a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullRequestSighting {
    /// A link to a pull request appeared; `since` is when the command or agent turn started.
    Link { url: String, since: SystemTime },
    /// An agent that reports its status ended the turn that started at `since`.
    TurnEnded { since: SystemTime },
}

impl EventEmitter<PullRequestSighting> for TerminalSessionView {}

/// How long output settles before the screen is read for links, so a redraw or a link split
/// across two reads is read whole.
const LINK_SCAN_DELAY: Duration = Duration::from_millis(150);
/// The most scrollback rows one scan reads.
const LINK_SCAN_ROWS: usize = 500;
/// The most hidden links kept between two scans.
const MAX_PENDING_LINKS: usize = 64;

/// An active SSH file upload started, progressed, finished, or was cancelled.
pub struct SshUploadChanged;

impl EventEmitter<SshUploadChanged> for TerminalSessionView {}

/// Snapshot of an in-flight SSH file upload for titlebar status and popover rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshUploadStatusSnapshot {
    pub tab_id: u32,
    pub file_name: String,
    pub file_index: usize,
    pub file_count: usize,
    pub bytes_sent: u64,
    pub total_bytes: u64,
}

fn is_gh_pr_mutation(command: &str) -> bool {
    const MUTATING_SUBCOMMANDS: &[&str] = &["create", "merge", "close", "reopen", "ready", "edit"];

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

/// Retained terminal view for one sidebar Terminal tab.
pub type OpenLocalFileCallback = Rc<dyn Fn(PathBuf, &mut Window, &mut App) + 'static>;

pub struct TerminalSessionView {
    tab_id: u32,
    project_id: Option<u32>,
    shell_id: Option<u32>,
    pty_write_queue: Option<Arc<PtyWriteQueue>>,
    pty_write_sink: Option<PtyWriteSink>,
    pty_resize_sink: Option<PtyResizeSink>,
    ssh_session: Option<ActiveSshSession>,
    ssh_peek_blocks: bool,
    ssh_upload: Option<ActiveSshUpload>,
    ssh_upload_error: Option<String>,
    on_open_file: Option<OpenLocalFileCallback>,
    cwd: String,
    shell_cwd: Option<String>,
    restore_cwd: Option<String>,
    blocks: Vec<CommandBlock>,
    history: Vec<CommandHistory>,
    history_cursor: Option<usize>,
    history_draft: Option<String>,
    navigating_history: bool,
    history_modal: Option<Entity<TerminalHistoryModal>>,
    active_token: Option<String>,
    /// The command and block token waiting for a new Terminal's shell to start.
    first_command: Option<(String, String)>,
    running: bool,
    show_running: bool,
    /// A command just ended while the view held focus for it: the command line takes it back.
    refocus_composer: bool,
    running_command: String,
    /// What the running command reported about itself.
    reports: Reports,
    /// What the last command left behind.
    outcome: Option<TerminalStatus>,
    /// The status last emitted, so one the user has seen is not told again.
    status: Option<TerminalStatus>,
    closed: bool,
    error: Option<String>,
    branch: Option<TerminalBranch>,
    branch_choices: Vec<BranchChoice>,
    branch_loading: bool,
    branch_error: Option<String>,
    branch_popover_open: bool,
    branch_popover_focus: FocusHandle,
    branch_highlight_ix: usize,
    branch_scroll_handle: ScrollHandle,
    restore_focus_on_branch_close: bool,
    branch_focus_filter_on_load: bool,
    branch_filter: Entity<InputState>,
    fullscreen_parser: vt100::Parser<TerminalQueryHandler>,
    /// The full-screen parser's screen as last drawn; cleared when it changes.
    fullscreen_screen: Option<Rc<RefCell<vt100::Screen>>>,
    /// An empty screen the size of the PTY, which the measuring grid compares its cells against.
    pty_screen: Rc<RefCell<vt100::Screen>>,
    /// Wheel lines not yet sent to a full-screen program (trackpads scroll in fractions).
    wheel_lines: f32,
    /// Pixels scrolled above live bottom in full-screen SSH primary-screen scrollback.
    fullscreen_scroll_offset_px: f32,
    fullscreen_scroll_ease: SmoothPixelEase,
    fullscreen_scroll_tick_scheduled: bool,
    inline_scroll_ease: SmoothPixelEase,
    inline_scroll_tick_scheduled: bool,
    fullscreen_selection: Option<((u32, u16), (u32, u16))>,
    link_hint: Option<TerminalLinkHint>,
    drag_anchor: Rc<Cell<Option<(u32, u16)>>>,
    drag_mouse_pos: Rc<Cell<Option<gpui_kit::Point<gpui_kit::Pixels>>>>,
    drag_down_pos: Rc<Cell<Option<gpui_kit::Point<gpui_kit::Pixels>>>>,
    drag_geometry: Rc<Cell<Option<DragViewportGeometry>>>,
    drag_autoscroll_scheduled: bool,
    drag_autoscroll_last_tick: Option<Instant>,
    link_hint_anchor: Rc<Cell<Option<(u32, u16)>>>,
    link_hover_state: Rc<Cell<bool>>,
    mouse_track: MouseTrackState,
    scroll_handle: ScrollHandle,
    /// Whether incoming inline PTY output should keep `scroll_handle` pinned to the bottom.
    follow_output: bool,
    /// The candidates Tab offered for the command line's word, while they are open.
    completion: Option<CompletionMenu>,
    /// The completion menu's list, scrolled to keep the chosen candidate in view.
    completion_scroll: ScrollHandle,
    pty_rows: u16,
    pty_cols: u16,
    block_parser: BlockParser,
    alt_screen_filter: AltScreenFilter,
    sync_output: bool,
    composer: Entity<TextareaState>,
    focus_handle: FocusHandle,
    on_place_change: PlaceChangeCallback,
    on_running_change: RunningChangeCallback,
    on_shell_start: ShellStartCallback,
    _bridge_tasks: Vec<Task<()>>,
    _remote_task: Option<Task<()>>,
    _indicator_task: Option<Task<()>>,
    _sync_flush_task: Option<Task<()>>,
    /// When the running command started, and the agent turn in it, for telling a new pull
    /// request from an older one.
    command_since: SystemTime,
    turn_since: Option<SystemTime>,
    /// The pull request links the running command already showed.
    links_sighted: HashSet<String>,
    /// The rows that had left the running block's screen at the last scan for links.
    link_scan_rows: usize,
    _link_scan_task: Option<Task<()>>,
    last_output_notify: Option<Instant>,
    _notify_coalesce_task: Option<Task<()>>,
    rewrap_generation: u64,
    _rewrap_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

const MAX_COMMAND_HISTORY: usize = 300;
const FULLSCREEN_SCROLLBACK_LINES: usize = 10_000;
const LEGACY_TERMINAL_HISTORY_PREFIX: &str = "oxide:terminal-history:";
static NEXT_CLIPBOARD_DROP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn merge_command_history(base: &[CommandHistory], extra: &[CommandHistory]) -> Vec<CommandHistory> {
    let mut merged = Vec::with_capacity(base.len() + extra.len());
    let mut seen = HashSet::with_capacity(base.len() + extra.len());
    for entry in base.iter().chain(extra.iter()) {
        if seen.insert((entry.at, entry.command.clone())) {
            merged.push(entry.clone());
        }
    }
    merged.sort_by_key(|entry| entry.at);
    if merged.len() > MAX_COMMAND_HISTORY {
        let excess = merged.len() - MAX_COMMAND_HISTORY;
        merged.drain(..excess);
    }
    merged
}

fn load_shared_history(storage: &UiStorage) -> Vec<CommandHistory> {
    if let Some(mut global) = storage.read::<Vec<CommandHistory>>(keys::TERMINAL_HISTORY) {
        if global.len() > MAX_COMMAND_HISTORY {
            let excess = global.len() - MAX_COMMAND_HISTORY;
            global.drain(..excess);
        }
        return global;
    }
    let legacy =
        storage.read_all_with_prefix::<Vec<CommandHistory>>(LEGACY_TERMINAL_HISTORY_PREFIX);
    let mut merged = Vec::new();
    for (key, entries) in legacy {
        if key == keys::TERMINAL_HISTORY {
            continue;
        }
        merged = merge_command_history(&merged, &entries);
    }
    merged
}

fn load_terminal_history(
    storage: &UiStorage,
    tab_key: &str,
    restored: Option<&PersistedTerminalSession>,
) -> Vec<CommandHistory> {
    if let Some(mut entries) = storage.read::<Vec<CommandHistory>>(&keys::terminal_history(tab_key))
    {
        if entries.len() > MAX_COMMAND_HISTORY {
            let excess = entries.len() - MAX_COMMAND_HISTORY;
            entries.drain(..excess);
        }
        return entries;
    }
    if let Some(session) = restored
        && !session.blocks.is_empty()
    {
        return session
            .blocks
            .iter()
            .map(|block| CommandHistory {
                command: block.command.clone(),
                at: block.at,
                exit_code: block.exit_code,
            })
            .collect();
    }
    load_shared_history(storage)
}

fn record_shared_history_entry(storage: &UiStorage, entry: CommandHistory) {
    let mut shared = load_shared_history(storage);
    let needs_sort = shared.last().is_some_and(|last| last.at > entry.at);
    shared.push(entry);
    if needs_sort {
        shared.sort_by_key(|e| e.at);
    }
    if shared.len() > MAX_COMMAND_HISTORY {
        let excess = shared.len() - MAX_COMMAND_HISTORY;
        shared.drain(..excess);
    }
    storage.write(keys::TERMINAL_HISTORY, &shared);
}

fn update_shared_history_exit_code(storage: &UiStorage, at: i64, command: &str, exit_code: i32) {
    let mut shared = load_shared_history(storage);
    if let Some(entry) = shared
        .iter_mut()
        .rev()
        .find(|e| e.at == at && e.command == command && e.exit_code.is_none())
    {
        entry.exit_code = Some(exit_code);
        storage.write(keys::TERMINAL_HISTORY, &shared);
    }
}

fn image_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Svg => "svg",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    }
}

fn materialize_clipboard_image(img: &Image) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("oxide-drops");
    if let Err(err) = oxide_platform::fs::create_private_dir_all(&dir) {
        diag::best_effort("terminal.paste: create image dir", Err::<(), _>(err));
        return None;
    }
    let seq = NEXT_CLIPBOARD_DROP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!(
        "pasted-{}-{seq}.{}",
        now_ms(),
        image_extension(img.format)
    ));
    let mut file = match oxide_platform::fs::create_private_file(&path) {
        Ok(file) => file,
        Err(err) => {
            diag::best_effort("terminal.paste: create image file", Err::<(), _>(err));
            return None;
        }
    };
    if let Err(err) = std::io::Write::write_all(&mut file, &img.bytes) {
        diag::best_effort("terminal.paste: write image file", Err::<(), _>(err));
        return None;
    }
    Some(path)
}

/// Extracts file or image upload items from clipboard entries before falling back to plain text,
/// marking materialized clipboard images for cleanup after transfer.
fn clipboard_upload_items_from_entries(entries: &[ClipboardEntry]) -> Vec<SshUploadItem> {
    let mut external_paths = Vec::new();
    for entry in entries {
        if let ClipboardEntry::ExternalPaths(external) = entry {
            external_paths.extend(external.paths().iter().cloned());
        }
    }
    if !external_paths.is_empty() {
        return external_paths
            .into_iter()
            .map(|path| SshUploadItem {
                path,
                remove_after: false,
            })
            .collect();
    }

    let mut image_items = Vec::new();
    for entry in entries {
        if let ClipboardEntry::Image(img) = entry
            && let Some(path) = materialize_clipboard_image(img)
        {
            image_items.push(SshUploadItem {
                path,
                remove_after: true,
            });
        }
    }
    image_items
}

/// Extracts file or image paths from clipboard entries before falling back to plain text,
/// since OS file/image copies often include the filename as a companion string entry.
fn clipboard_paths_from_entries(entries: &[ClipboardEntry]) -> Vec<PathBuf> {
    clipboard_upload_items_from_entries(entries)
        .into_iter()
        .map(|item| item.path)
        .collect()
}

fn is_bare_ctrl_v(keystroke: &gpui_kit::Keystroke) -> bool {
    let m = &keystroke.modifiers;
    m.control && !m.shift && !m.alt && !m.platform && keystroke.key.eq_ignore_ascii_case("v")
}

/// Returns the clipboard text only when the clipboard holds plain text without any image or
/// external file entries alongside it.
fn clipboard_text_only(item: &ClipboardItem) -> Option<String> {
    let has_non_text = item.entries().iter().any(|entry| {
        matches!(
            entry,
            ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_)
        )
    });
    if has_non_text {
        return None;
    }
    item.text().filter(|text| !text.is_empty())
}

pub(crate) fn format_ssh_upload_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn ended_agent_banner(
    agent: Option<CliAgent>,
    finished: bool,
    agent_ran: bool,
    has_visible_output: bool,
) -> Option<CliAgent> {
    agent.filter(|_| finished && agent_ran && !has_visible_output)
}

impl TerminalSessionView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tab_id: u32,
        project_id: Option<u32>,
        root_path: Option<&str>,
        start_folder: Option<String>,
        auto_start: bool,
        on_place_change: PlaceChangeCallback,
        on_running_change: RunningChangeCallback,
        on_shell_start: ShellStartCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let tab_key = tab_id.to_string();
        let restored = if restore_session_enabled(&storage) {
            storage.read::<PersistedTerminalSession>(&keys::terminal_session(&tab_key))
        } else {
            None
        };
        let history = if restore_session_enabled(&storage) {
            load_terminal_history(&storage, &tab_key, restored.as_ref())
        } else {
            load_shared_history(&storage)
        };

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

        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("")
        });
        let branch_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches…"));
        let focus_handle = cx.focus_handle();

        let _subscriptions = vec![
            cx.on_focus(&focus_handle, window, |this, window, cx| {
                if window.is_window_active() {
                    this.send_focus_report(true, cx);
                }
            }),
            cx.on_blur(&focus_handle, window, |this, _, cx| {
                this.send_focus_report(false, cx);
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if this.focus_handle.is_focused(window) {
                    this.send_focus_report(window.is_window_active(), cx);
                }
            }),
            cx.subscribe_in(
                &composer,
                window,
                |this, state, event, window, cx| match event {
                    InputEvent::PressEnter { secondary, shift } => {
                        if !secondary && !shift {
                            let cmd = state.read(cx).value().to_string();
                            this.submit_command(&cmd, window, cx);
                        }
                    }
                    InputEvent::Change => {
                        if !this.navigating_history {
                            this.history_cursor = None;
                            this.history_draft = None;
                        }
                        // Typing (anything but the menu putting its choice in) closes the menu.
                        let value = state.read(cx).value();
                        if this
                            .completion
                            .as_ref()
                            .is_some_and(|menu| menu.line() != value.as_str())
                        {
                            this.completion = None;
                        }
                        // Typing brings the command line's end into view, as a terminal does.
                        this.follow_output = true;
                        this.scroll_handle.scroll_to_bottom();
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &branch_filter,
                window,
                |this, _, ev: &InputEvent, _, cx| match ev {
                    InputEvent::Change => {
                        this.branch_highlight_ix = 0;
                        this.branch_scroll_handle.scroll_to_item(0);
                        cx.notify();
                    }
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false,
                    } => {
                        this.confirm_highlighted_branch(cx);
                    }
                    _ => {}
                },
            ),
        ];

        let remote_task = auto_start.then(|| {
            cx.spawn(async move |this, cx: &mut AsyncApp| {
                loop {
                    cx.background_executor().timer(REMOTE_CHECK_INTERVAL).await;
                    let _updated = this.update(cx, |this, cx| {
                        this.check_remote_branch(cx);
                    });
                }
            })
        });

        let mut view = Self {
            tab_id,
            project_id,
            shell_id: None,
            pty_write_queue: None,
            pty_write_sink: None,
            pty_resize_sink: None,
            ssh_session: None,
            ssh_peek_blocks: false,
            ssh_upload: None,
            ssh_upload_error: None,
            on_open_file: None,
            cwd: readable_path(initial_cwd),
            shell_cwd: restored_cwd.clone(),
            restore_cwd: restored_cwd,
            blocks,
            history,
            history_cursor: None,
            history_draft: None,
            navigating_history: false,
            history_modal: None,
            active_token: None,
            first_command: None,
            running: false,
            show_running: false,
            refocus_composer: false,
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
            branch_popover_open: false,
            branch_popover_focus: cx.focus_handle(),
            branch_highlight_ix: 0,
            branch_scroll_handle: ScrollHandle::new(),
            restore_focus_on_branch_close: false,
            branch_focus_filter_on_load: false,
            branch_filter,
            fullscreen_parser: vt100::Parser::new_with_callbacks(
                nz(pty_rows),
                nz(pty_cols),
                FULLSCREEN_SCROLLBACK_LINES,
                TerminalQueryHandler::default(),
            ),
            fullscreen_screen: None,
            pty_screen: Rc::new(RefCell::new(
                vt100::Parser::new(nz(pty_rows), nz(pty_cols), 0)
                    .screen()
                    .clone(),
            )),
            wheel_lines: 0.0,
            fullscreen_scroll_offset_px: 0.0,
            fullscreen_scroll_ease: SmoothPixelEase::default(),
            fullscreen_scroll_tick_scheduled: false,
            inline_scroll_ease: SmoothPixelEase::default(),
            inline_scroll_tick_scheduled: false,
            fullscreen_selection: None,
            link_hint: None,
            drag_anchor: Rc::new(Cell::new(None)),
            drag_mouse_pos: Rc::new(Cell::new(None)),
            drag_down_pos: Rc::new(Cell::new(None)),
            drag_geometry: Rc::new(Cell::new(None)),
            drag_autoscroll_scheduled: false,
            drag_autoscroll_last_tick: None,
            link_hint_anchor: Rc::new(Cell::new(None)),
            link_hover_state: Rc::new(Cell::new(false)),
            mouse_track: Rc::new(RefCell::new(TerminalMouseTrack::default())),
            scroll_handle: ScrollHandle::new(),
            follow_output: true,
            completion: None,
            completion_scroll: ScrollHandle::new(),
            pty_rows,
            pty_cols,
            block_parser: BlockParser::default(),
            alt_screen_filter: AltScreenFilter::default(),
            sync_output: false,
            composer,
            focus_handle,
            on_place_change,
            on_running_change,
            on_shell_start,
            _bridge_tasks: Vec::new(),
            _remote_task: remote_task,
            _indicator_task: None,
            _sync_flush_task: None,
            command_since: SystemTime::now(),
            turn_since: None,
            links_sighted: HashSet::new(),
            link_scan_rows: 0,
            _link_scan_task: None,
            last_output_notify: None,
            _notify_coalesce_task: None,
            rewrap_generation: 0,
            _rewrap_task: None,
            _subscriptions,
        };

        if auto_start {
            view.start_shell(cx);
        }
        view
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        self.composer.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Focuses the active input target for this terminal: the PTY view while a command or
    /// alternate screen is active, or the command line when idle.
    pub fn focus_for_input(&self, window: &mut Window, cx: &mut App) {
        if self.running || self.fullscreen_parser_active() {
            self.focus_handle.focus(window, cx);
        } else {
            self.focus_composer(window, cx);
        }
    }

    pub fn has_input_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.is_focused(window)
            || self.composer.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn shell_id(&self) -> Option<u32> {
        self.shell_id
    }

    pub fn is_branch_popover_open(&self) -> bool {
        self.branch_popover_open
    }

    #[doc(hidden)]
    pub fn attach_shell_branch_for_test(
        &mut self,
        shell_id: u32,
        branch: TerminalBranch,
        cx: &mut Context<Self>,
    ) {
        self.shell_id = Some(shell_id);
        self.branch = Some(branch);
        cx.notify();
    }

    pub fn start_shell(&mut self, cx: &mut Context<Self>) {
        if let Some(old_id) = self.forget_shell() {
            let core = Arc::clone(&CoreGlobal::read(cx).core);
            cx.background_executor()
                .spawn(async move {
                    diag::best_effort("close old terminal", core.close_terminal(old_id));
                })
                .detach();
        }

        let project_id = self.project_id;
        run_core(
            cx,
            move |core| {
                let summary = core.start_block_terminal(project_id)?;
                let out_rx = core.subscribe_terminal(summary.id)?;
                let place_rx = core.subscribe_terminal_place(summary.id)?;
                let branch_rx = core.subscribe_terminal_branch(summary.id)?;
                Ok::<_, oxide_core::Error>((summary, out_rx, place_rx, branch_rx))
            },
            |this, result, cx| match result {
                Ok((summary, out_rx, place_rx, branch_rx)) => {
                    this.shell_started(summary.id, cx);

                    let out_task = bridge_byte_channel_until_end(
                        out_rx,
                        cx,
                        |this, chunk, cx| {
                            this.process_pty_bytes(chunk, cx);
                        },
                        move |this, cx| this.output_channel_ended(summary.id, cx),
                    );
                    let place_task = bridge_channel(place_rx, cx, |this, places, cx| {
                        if let Some(place) = places.into_iter().last() {
                            this.cwd = readable_path(&place.folder);
                            this.shell_cwd = Some(place.folder.clone());
                            (this.on_place_change)(place, cx);
                            cx.notify();
                        }
                    });
                    let branch_task = bridge_channel(branch_rx, cx, |this, branches, cx| {
                        if let Some(branch) = branches.into_iter().last() {
                            this.branch = branch;
                            cx.notify();
                        }
                    });
                    this._bridge_tasks = vec![out_task, place_task, branch_task];
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    if this.first_command.take().is_some() {
                        this.set_running(false, String::new(), cx);
                        this.active_token = None;
                    }
                    cx.notify();
                }
            },
        )
        .detach();
    }

    /// Takes hold of the shell that just started and types into it what waited for it.
    fn shell_started(&mut self, shell_id: u32, cx: &mut Context<Self>) {
        self.shell_id = Some(shell_id);
        self.pty_write_queue = Some(Arc::new(PtyWriteQueue::new(shell_id)));
        (self.on_shell_start)(shell_id, cx);
        if let Some(line) = self.take_return_line() {
            self.write_bytes(line.into_bytes(), cx);
        }
        if let Some((command, token)) = self.first_command.take() {
            self.send_block(shell_id, command, token, cx);
        }
    }

    /// Lets go of the current shell before a new one starts, and returns its id so it can be closed.
    /// The new shell goes back to the folder the old one was in, by the `cd` a restored one gets.
    fn forget_shell(&mut self) -> Option<u32> {
        let old_id = self.shell_id.take();
        if old_id.is_some() {
            self.restore_cwd = self.shell_cwd.clone();
            self.pty_write_queue = None;
        }
        self._bridge_tasks.clear();
        self.reset_shell_state();
        self.closed = false;
        self.error = None;
        self.running = false;
        self.show_running = false;
        old_id
    }

    /// What a view keeps only for the shell it reads: the running block, the history popover and
    /// the output modes the shell left on.
    fn reset_shell_state(&mut self) {
        self.first_command = None;
        self.active_token = None;
        self.history_modal = None;
        self.alt_screen_filter.reset();
        self.sync_output = false;
        self._sync_flush_task = None;
        self.last_output_notify = None;
        self._notify_coalesce_task = None;
    }

    /// The line typed into a new shell first: a `cd` back to the saved or the old shell's folder.
    fn take_return_line(&mut self) -> Option<String> {
        self.restore_cwd
            .take()
            .map(|cwd| change_directory_line(&cwd, cfg!(windows)))
    }

    #[cfg(test)]
    pub(crate) fn set_pty_write_sink(&mut self, sink: impl Fn(&[u8]) + Send + Sync + 'static) {
        self.pty_write_sink = Some(Arc::new(sink));
    }

    #[cfg(test)]
    pub(crate) fn set_pty_resize_sink(&mut self, sink: impl Fn(u16, u16) + Send + Sync + 'static) {
        self.pty_resize_sink = Some(Arc::new(sink));
    }

    fn fullscreen_parser_active(&self) -> bool {
        self.fullscreen_parser.screen().alternate_screen() || self.ssh_session.is_some()
    }

    fn is_fullscreen_viewport(&self) -> bool {
        self.fullscreen_parser.screen().alternate_screen()
            || (self.ssh_session.is_some() && !self.ssh_peek_blocks)
    }

    #[cfg(test)]
    fn toggle_ssh_peek_blocks(&mut self, cx: &mut Context<Self>) {
        if self.ssh_session.is_some() {
            self.ssh_peek_blocks = !self.ssh_peek_blocks;
            cx.notify();
        }
    }

    fn mark_ssh_user_interacted(&mut self) {
        if let Some(ssh) = &mut self.ssh_session {
            ssh.user_interacted = true;
        }
    }

    fn write_bytes(&self, bytes: Vec<u8>, cx: &App) {
        if bytes.is_empty() {
            return;
        }
        if let Some(sink) = &self.pty_write_sink {
            sink(&bytes);
        }
        let Some(queue) = self.pty_write_queue.as_ref().map(Arc::clone) else {
            return;
        };
        queue.enqueue(bytes, Arc::clone(&CoreGlobal::read(cx).core), cx);
    }

    /// Whether incoming inline output should auto-scroll to the bottom.
    fn follows_output(&self) -> bool {
        self.follow_output
    }

    fn is_inline_at_bottom(&self) -> bool {
        let max = self.scroll_handle.max_offset().y;
        self.scroll_handle.offset().y <= -max + px(4.)
    }

    /// A command ended: whatever full-screen mode it left on goes with it, as when each command
    /// has its own terminal. A program killed before it restored the screen would otherwise keep
    /// the Terminal full-screen with its last frame.
    fn leave_fullscreen(&mut self) {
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
            self.fullscreen_selection = None;
            self.wheel_lines = 0.0;
            self.fullscreen_scroll_offset_px = 0.0;
            self.fullscreen_scroll_ease.cancel();
        }
    }

    fn current_terminal_line_height(&self, cx: &App) -> f32 {
        let size = f32::from(
            OxideTheme::read(cx)
                .appearance
                .font_style(crate::theme::FontRole::Terminal)
                .size,
        );
        terminal_cell_line_height(size)
    }

    fn max_fullscreen_scroll_px(&self, line_height: f32) -> f32 {
        (self.fullscreen_parser.screen().scrollback_len() as f32) * line_height
    }

    #[cfg(test)]
    fn is_fullscreen_scrolled_up(&self) -> bool {
        self.ssh_session.is_some()
            && !self.ssh_peek_blocks
            && !self.fullscreen_parser.screen().alternate_screen()
            && self.fullscreen_scroll_offset_px > 0.5
    }

    fn cancel_scroll_animations(&mut self) {
        self.fullscreen_scroll_ease.cancel();
        self.inline_scroll_ease.cancel();
    }

    fn snap_fullscreen_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.fullscreen_scroll_ease.cancel();
        if self.fullscreen_scroll_offset_px != 0.0 {
            self.fullscreen_scroll_offset_px = 0.0;
            cx.notify();
        }
    }

    fn clear_fullscreen_scrollback(&mut self, cx: &mut Context<Self>) {
        self.fullscreen_scroll_ease.cancel();
        self.fullscreen_scroll_offset_px = 0.0;
        self.fullscreen_selection = None;
        self.fullscreen_parser.screen_mut().clear_scrollback();
        self.fullscreen_screen = None;
        cx.notify();
    }

    fn schedule_scroll_tick(
        &mut self,
        target: ScrollTarget,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (scheduled, ease) = match target {
            ScrollTarget::Fullscreen => (
                &mut self.fullscreen_scroll_tick_scheduled,
                &mut self.fullscreen_scroll_ease,
            ),
            ScrollTarget::Inline => (
                &mut self.inline_scroll_tick_scheduled,
                &mut self.inline_scroll_ease,
            ),
        };
        if *scheduled || ease.is_idle() {
            return;
        }
        *scheduled = true;
        let entity = cx.entity();
        window.on_next_frame(move |window, cx| {
            entity.update(cx, |this, cx| {
                let now = cx.background_executor().now();
                let reduce_motion = cx.reduce_motion();
                let (scheduled, ease) = match target {
                    ScrollTarget::Fullscreen => (
                        &mut this.fullscreen_scroll_tick_scheduled,
                        &mut this.fullscreen_scroll_ease,
                    ),
                    ScrollTarget::Inline => (
                        &mut this.inline_scroll_tick_scheduled,
                        &mut this.inline_scroll_ease,
                    ),
                };
                *scheduled = false;
                let step = if reduce_motion {
                    ease.drain_all()
                } else {
                    ease.advance(now)
                };
                let mut hit_bound = false;
                if let Some(delta) = step {
                    hit_bound = match target {
                        ScrollTarget::Fullscreen => {
                            let line_h = this.current_terminal_line_height(cx);
                            let max_px = this.max_fullscreen_scroll_px(line_h);
                            let next =
                                (this.fullscreen_scroll_offset_px + delta).clamp(0.0, max_px);
                            if (next - this.fullscreen_scroll_offset_px).abs() > 1e-4 {
                                this.fullscreen_scroll_offset_px = next;
                                cx.notify();
                            }
                            (next <= 0.0 && delta < 0.0) || (next >= max_px && delta > 0.0)
                        }
                        ScrollTarget::Inline => {
                            let cur = this.scroll_handle.offset();
                            let max_y = f32::from(this.scroll_handle.max_offset().y).max(0.0);
                            let next_y = (f32::from(cur.y) + delta).clamp(-max_y, 0.0);
                            this.scroll_handle.set_offset(point(cur.x, px(next_y)));
                            if this.is_inline_at_bottom() {
                                this.follow_output = true;
                            }
                            cx.notify();
                            (next_y >= 0.0 && delta > 0.0) || (next_y <= -max_y && delta < 0.0)
                        }
                    };
                }
                let ease = match target {
                    ScrollTarget::Fullscreen => &mut this.fullscreen_scroll_ease,
                    ScrollTarget::Inline => &mut this.inline_scroll_ease,
                };
                if hit_bound {
                    ease.cancel();
                }
                if !ease.is_idle() {
                    this.schedule_scroll_tick(target, window, cx);
                }
            });
        });
    }

    fn maybe_schedule_drag_autoscroll(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.drag_autoscroll_scheduled {
            return;
        }
        let Some(mouse_pos) = self.drag_mouse_pos.get() else {
            return;
        };
        let Some(geom) = self.drag_geometry.get() else {
            return;
        };
        let has_drag = self.drag_anchor.get().is_some()
            || self.blocks.iter().any(|b| b.drag_anchor.get().is_some());
        if !has_drag {
            return;
        }
        let down_y = self.drag_down_pos.get().map(|p| f32::from(p.y));
        let speed = selection_autoscroll_speed_px_per_sec(
            f32::from(mouse_pos.y),
            down_y,
            geom.viewport_top,
            geom.viewport_bottom,
            geom.line_height,
        );
        if speed == 0.0 {
            self.drag_autoscroll_last_tick = None;
            return;
        }
        self.drag_autoscroll_scheduled = true;
        if self.drag_autoscroll_last_tick.is_none() {
            self.drag_autoscroll_last_tick = Some(cx.background_executor().now());
        }
        let entity = cx.entity();
        window.on_next_frame(move |window, cx| {
            entity.update(cx, |this, cx| {
                this.step_drag_autoscroll(window, cx);
            });
        });
    }

    fn step_drag_autoscroll(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_autoscroll_scheduled = false;
        let Some(mouse_pos) = self.drag_mouse_pos.get() else {
            self.drag_autoscroll_last_tick = None;
            return;
        };
        let Some(mut geom) = self.drag_geometry.get() else {
            self.drag_autoscroll_last_tick = None;
            return;
        };
        let now = cx.background_executor().now();
        let raw_dt = self
            .drag_autoscroll_last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(0.0);
        let dt = if raw_dt <= 0.0 {
            1.0 / 60.0
        } else {
            raw_dt.clamp(0.001, 0.05)
        };
        let down_y = self.drag_down_pos.get().map(|p| f32::from(p.y));
        let speed = selection_autoscroll_speed_px_per_sec(
            f32::from(mouse_pos.y),
            down_y,
            geom.viewport_top,
            geom.viewport_bottom,
            geom.line_height,
        );
        if speed == 0.0 {
            self.drag_autoscroll_last_tick = None;
            return;
        }
        let delta_px = speed * dt;

        let mut scrolled = false;
        if let Some(start) = self.drag_anchor.get() {
            let alt_screen = self.fullscreen_parser.screen().alternate_screen();
            if self.ssh_session.is_some() && !alt_screen && geom.line_height > 0.0 {
                self.fullscreen_scroll_ease.cancel();
                let max_px = self.max_fullscreen_scroll_px(geom.line_height);
                let next = (self.fullscreen_scroll_offset_px - delta_px).clamp(0.0, max_px);
                if (next - self.fullscreen_scroll_offset_px).abs() > 1e-4 {
                    self.fullscreen_scroll_offset_px = next;
                    let (screen_rows, _) = self.fullscreen_parser.screen().size();
                    let (_, start_row, _, subpixel_shift) = fullscreen_scroll_window(
                        self.fullscreen_parser.screen().scrollback_len(),
                        screen_rows.get(),
                        (geom.viewport_bottom - geom.viewport_top).max(0.0),
                        geom.line_height,
                        next,
                        alt_screen,
                    );
                    geom.start_row = start_row;
                    geom.row_origin_y = geom.viewport_top + subpixel_shift;
                    self.drag_geometry.set(Some(geom));
                    let end = geom.cell_at_clamped(f32::from(mouse_pos.x), f32::from(mouse_pos.y));
                    if end != start {
                        self.fullscreen_selection = Some((start, end));
                    }
                    scrolled = true;
                    cx.notify();
                }
            }
        } else if let Some((block_ix, start)) = self
            .blocks
            .iter()
            .enumerate()
            .find_map(|(ix, b)| b.drag_anchor.get().map(|a| (ix, a)))
        {
            self.inline_scroll_ease.cancel();
            let cur = self.scroll_handle.offset();
            let max_y = f32::from(self.scroll_handle.max_offset().y).max(0.0);
            let next_y = (f32::from(cur.y) - delta_px).clamp(-max_y, 0.0);
            let shift_y = next_y - f32::from(cur.y);
            if shift_y.abs() > 1e-4 {
                self.scroll_handle.set_offset(point(cur.x, px(next_y)));
                geom.row_origin_y += shift_y;
                self.drag_geometry.set(Some(geom));
                let end = geom.cell_at_clamped(f32::from(mouse_pos.x), f32::from(mouse_pos.y));
                if end != start
                    && let Some(block) = self.blocks.get_mut(block_ix)
                {
                    block.selection = Some((start, end));
                }
                scrolled = true;
                cx.notify();
            }
        }

        if scrolled {
            self.drag_autoscroll_last_tick = Some(now);
            self.maybe_schedule_drag_autoscroll(window, cx);
        } else {
            self.drag_autoscroll_last_tick = None;
        }
    }

    /// Sends a wheel turn to the full-screen program: as mouse wheel events when it asked for the
    /// mouse, as arrow keys in alternate screen, or as 1:1 sub-pixel primary-screen scrollback in SSH.
    fn scroll_fullscreen(&mut self, scroll: TerminalGridScroll, cx: &mut Context<Self>) {
        if self.link_hint.take().is_some() {
            cx.notify();
        }
        let (mouse_mode, mouse_encoding) = self.active_mouse_protocol();
        let screen = self.fullscreen_parser.screen();
        if mouse_mode == vt100::MouseProtocolMode::None && !screen.alternate_screen() {
            if self.ssh_session.is_some() && scroll.line_height > 0.0 {
                if scroll.is_pixels {
                    self.fullscreen_scroll_ease.cancel();
                }
                let max_px = self.max_fullscreen_scroll_px(scroll.line_height);
                let next = (self.fullscreen_scroll_offset_px + scroll.delta_px).clamp(0.0, max_px);
                if (next - self.fullscreen_scroll_offset_px).abs() > 1e-4 {
                    self.fullscreen_scroll_offset_px = next;
                    cx.notify();
                }
            }
            return;
        }

        let lines = if scroll.line_height > 0.0 {
            scroll.delta_px / scroll.line_height
        } else {
            return;
        };
        self.wheel_lines += lines;
        let steps = self.wheel_lines.trunc();
        if steps == 0.0 {
            return;
        }
        self.wheel_lines -= steps;
        let up = steps > 0.0;
        let count = steps.abs().min(50.0) as usize;
        let mut bytes = Vec::new();
        if mouse_mode != vt100::MouseProtocolMode::None {
            let button: u16 = if up { 64 } else { 65 };
            let (x, y) = (scroll.col.saturating_add(1), scroll.row.saturating_add(1));
            for _ in 0..count {
                match mouse_encoding {
                    vt100::MouseProtocolEncoding::Sgr => {
                        bytes.extend_from_slice(format!("\x1b[<{button};{x};{y}M").as_bytes());
                    }
                    vt100::MouseProtocolEncoding::Utf8 => {
                        bytes.extend_from_slice(b"\x1b[M");
                        for v in [button + 32, x + 32, y + 32] {
                            let ch = char::from_u32(u32::from(v)).unwrap_or(' ');
                            let mut buf = [0u8; 4];
                            bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                    }
                    vt100::MouseProtocolEncoding::Default => {
                        bytes.extend_from_slice(b"\x1b[M");
                        for v in [button + 32, x + 32, y + 32] {
                            bytes.push(u8::try_from(v).unwrap_or(u8::MAX));
                        }
                    }
                }
            }
        } else if screen.alternate_screen() {
            let key: &[u8] = match (up, screen.application_cursor()) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            for _ in 0..count {
                bytes.extend_from_slice(key);
            }
        }
        if !bytes.is_empty() {
            self.write_bytes(bytes, cx);
        }
    }

    fn handle_mouse_event(
        &mut self,
        kind: TerminalMouseKind,
        row: u16,
        col: u16,
        modifiers: gpui_kit::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(kind, TerminalMouseKind::Down(_)) {
            self.focus_handle.focus(window, cx);
        }
        let (mouse_mode, mouse_encoding) = self.active_mouse_protocol();
        if let Some(bytes) =
            encode_mouse_event(mouse_mode, mouse_encoding, kind, row, col, modifiers)
        {
            self.mark_ssh_user_interacted();
            self.write_bytes(bytes, cx);
        }
    }

    fn reset_fullscreen_parser(&mut self) {
        self.fullscreen_parser = vt100::Parser::new_with_callbacks(
            nz(self.pty_rows),
            nz(self.pty_cols),
            FULLSCREEN_SCROLLBACK_LINES,
            TerminalQueryHandler::default(),
        );
        self.fullscreen_screen = None;
        self.fullscreen_selection = None;
        self.fullscreen_scroll_offset_px = 0.0;
        self.fullscreen_scroll_ease.cancel();
    }

    fn feed_parser_with_callbacks(
        parser: &mut vt100::Parser<TerminalQueryHandler>,
        bytes: &[u8],
        palette: &OxidePalette,
        sync_output: bool,
    ) -> (Vec<u8>, bool) {
        {
            let cb = parser.callbacks_mut();
            cb.replies.clear();
            cb.sync_output = sync_output;
            cb.fg_rgb = hsla_to_rgb8(palette.terminal_fg);
            cb.bg_rgb = hsla_to_rgb8(palette.terminal_bg);
        }
        parser.process(bytes);
        let cb = parser.callbacks_mut();
        (std::mem::take(&mut cb.replies), cb.sync_output)
    }

    fn active_block_parser(
        &self,
    ) -> Option<&Arc<std::sync::Mutex<vt100::Parser<TerminalQueryHandler>>>> {
        let token = self.active_token.as_ref()?;
        self.blocks
            .iter()
            .find(|b| &b.token == token && b.started && !b.ended)
            .map(|b| &b.parser)
    }

    fn active_focus_reporting(&self) -> bool {
        let screen = self.fullscreen_parser.screen();
        if screen.alternate_screen() || self.ssh_session.is_some() {
            return self.fullscreen_parser.callbacks().focus_reporting;
        }
        if self.fullscreen_parser.callbacks().focus_reporting {
            return true;
        }
        self.active_block_parser().is_some_and(|p| {
            oxide_core::LockExt::lock_recover(&**p)
                .callbacks()
                .focus_reporting
        })
    }

    fn send_focus_report(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.active_focus_reporting() {
            let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            self.write_bytes(seq.to_vec(), cx);
        }
    }

    fn active_bracketed_paste(&self) -> bool {
        let screen = self.fullscreen_parser.screen();
        if screen.alternate_screen() || self.ssh_session.is_some() {
            return screen.bracketed_paste();
        }
        if screen.bracketed_paste() {
            return true;
        }
        self.active_block_parser().is_some_and(|p| {
            oxide_core::LockExt::lock_recover(&**p)
                .screen()
                .bracketed_paste()
        })
    }

    fn active_application_cursor(&self) -> bool {
        let screen = self.fullscreen_parser.screen();
        if screen.alternate_screen() || self.ssh_session.is_some() {
            return screen.application_cursor();
        }
        if screen.application_cursor() {
            return true;
        }
        self.active_block_parser().is_some_and(|p| {
            oxide_core::LockExt::lock_recover(&**p)
                .screen()
                .application_cursor()
        })
    }

    fn active_kitty_keyboard_flags(&self) -> u8 {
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
            let guard = oxide_core::LockExt::lock_recover(&**p);
            guard
                .callbacks()
                .kitty_keyboard
                .flags(guard.screen().alternate_screen())
        })
    }

    fn active_mouse_protocol(&self) -> (vt100::MouseProtocolMode, vt100::MouseProtocolEncoding) {
        let screen = self.fullscreen_parser.screen();
        let mode = screen.mouse_protocol_mode();
        if screen.alternate_screen()
            || self.ssh_session.is_some()
            || mode != vt100::MouseProtocolMode::None
        {
            return (mode, screen.mouse_protocol_encoding());
        }
        if let Some(parser) = self.active_block_parser() {
            let guard = oxide_core::LockExt::lock_recover(&**parser);
            let bscreen = guard.screen();
            let bmode = bscreen.mouse_protocol_mode();
            if bmode != vt100::MouseProtocolMode::None {
                return (bmode, bscreen.mouse_protocol_encoding());
            }
        }
        (mode, screen.mouse_protocol_encoding())
    }

    fn feed_fullscreen_parser(
        &mut self,
        bytes: &[u8],
        palette: &OxidePalette,
        cx: &mut Context<Self>,
    ) {
        let prev_sb = self.fullscreen_parser.screen().scrollback_len();
        let was_alt = self.fullscreen_parser.screen().alternate_screen();
        let normalized = normalize_vt_sequences(bytes);
        let (replies, sync_output) = Self::feed_parser_with_callbacks(
            &mut self.fullscreen_parser,
            &normalized,
            palette,
            self.sync_output,
        );
        self.apply_clipboard_writes(cx);
        self.fullscreen_screen = None;
        let next_sb = self.fullscreen_parser.screen().scrollback_len();
        let is_alt = self.fullscreen_parser.screen().alternate_screen();
        if !is_alt {
            self.fullscreen_parser
                .callbacks_mut()
                .kitty_keyboard
                .clear_alt();
        }
        if !was_alt && !is_alt && self.fullscreen_scroll_offset_px > 0.0 && next_sb > prev_sb {
            let line_h = self.current_terminal_line_height(cx);
            let max_px = self.max_fullscreen_scroll_px(line_h);
            let delta = (next_sb - prev_sb) as f32 * line_h;
            self.fullscreen_scroll_offset_px =
                (self.fullscreen_scroll_offset_px + delta).clamp(0.0, max_px);
        }
        if !replies.is_empty() {
            self.write_bytes(replies, cx);
        }
        self.sync_output = sync_output;
    }

    /// The view's output channel ended. Core ends it when the shell's output ends, and also drops a
    /// view that fell behind, so ask Core which: only the first is the shell exiting.
    fn output_channel_ended(&mut self, shell_id: u32, cx: &mut Context<Self>) {
        run_core(
            cx,
            move |core| core.terminal_output_ended(shell_id),
            move |this, ended, cx| {
                // A shell Core no longer has is gone too.
                if this.shell_id == Some(shell_id) && ended.unwrap_or(true) {
                    this.shell_exited(cx);
                }
            },
        )
        .detach();
    }

    /// The shell is gone: its unfinished blocks end with no exit status.
    fn shell_exited(&mut self, cx: &mut Context<Self>) {
        self.reset_shell_state();
        self.closed = true;
        self.leave_fullscreen();
        self.set_running(false, String::new(), cx);
        for b in &mut self.blocks {
            if !b.ended {
                b.ended = true;
                b.completed_at_ms = now_ms();
                compact_finished_block(b, self.pty_rows, self.pty_cols);
            }
        }
        cx.notify();
    }

    fn process_pty_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let before = self.running_program();
        let was_full_screen = self.fullscreen_parser.screen().alternate_screen();
        self.feed_pty_bytes(bytes, cx);
        if self.fullscreen_parser.screen().alternate_screen() != was_full_screen {
            self.publish_status(cx);
        }
        self.report_running_change(before.as_ref(), cx);
        self.schedule_link_scan(cx);
    }

    fn schedule_link_scan(&mut self, cx: &mut Context<Self>) {
        if !self.running || self.ssh_session.is_some() || self._link_scan_task.is_some() {
            return;
        }
        self._link_scan_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(LINK_SCAN_DELAY).await;
            let _updated = this.update(cx, |this, cx| this.scan_links(cx));
        }));
    }

    /// Reads what the running command showed since the last scan for links to pull requests.
    fn scan_links(&mut self, cx: &mut Context<Self>) {
        self._link_scan_task = None;
        let mut links =
            std::mem::take(&mut self.fullscreen_parser.callbacks_mut().pull_request_links);
        if let Some(parser) = self.active_block_parser().map(Arc::clone) {
            let mut parser = oxide_core::LockExt::lock_recover(&*parser);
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
        if self.fullscreen_parser.screen().alternate_screen() {
            links.extend(urls_from_row(self.fullscreen_parser.screen_mut(), 0));
        }
        for link in links {
            self.sight_link(&link, cx);
        }
    }

    /// Tells of a pull request link the first time the running command shows it. What a remote
    /// shell shows says nothing about this machine's Projects.
    fn sight_link(&mut self, url: &str, cx: &mut Context<Self>) {
        if !self.running || self.ssh_session.is_some() {
            return;
        }
        if let Some(url) = pull_request_link(url)
            && self.links_sighted.insert(url.clone())
        {
            let since = self.turn_since.unwrap_or(self.command_since);
            cx.emit(PullRequestSighting::Link { url, since });
        }
    }

    /// Tells the sidebar row what changed since `before`: the agent CLI, recognised only once a
    /// command started through an alias prints something, or the session it is in.
    fn report_running_change(&mut self, before: Option<&RunningProgram>, cx: &mut Context<Self>) {
        let now = self.running_program();
        if self.show_running && now.is_some() && now.as_ref() != before {
            (self.on_running_change)(now, cx);
            // Once recognised as an agent, running alone no longer means working.
            self.publish_status(cx);
        }
    }

    /// Looks for the running block's agent CLI among the foreground processes of its shell, which
    /// name it whatever alias, function or script started it.
    fn probe_foreground_programs(&self, cx: &mut Context<Self>) {
        let (Some(token), Some(shell_id)) = (self.active_token.clone(), self.shell_id) else {
            return;
        };
        run_core(
            cx,
            move |core| core.terminal_running_programs(&[shell_id]),
            move |this, programs, cx| this.learn_foreground_programs(&token, &programs, cx),
        )
        .detach();
    }

    /// A process that is an agent CLI outranks what the output suggested: a session about one
    /// agent may name it in another agent's title.
    fn learn_foreground_programs(
        &mut self,
        token: &str,
        programs: &[String],
        cx: &mut Context<Self>,
    ) {
        if self.active_token.as_deref() != Some(token) {
            return;
        }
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
            let palette = OxideTheme::read(cx).palette;
            if !early_output.is_empty() && !self.fullscreen_parser.screen().alternate_screen() {
                self.feed_fullscreen_parser(early_output.as_bytes(), &palette, cx);
            }
            let title = self
                .fullscreen_parser
                .callbacks_mut()
                .window_title
                .take()
                .and_then(|t| sanitize_ssh_title(&t));
            let used_alt_screen = self.fullscreen_parser.screen().alternate_screen();
            self.ssh_session = Some(ActiveSshSession {
                target,
                title,
                started_at,
                user_interacted: false,
                used_alt_screen,
            });
            self.ssh_peek_blocks = false;
            self.publish_status(cx);
            cx.notify();
        }
        self.report_running_change(before.as_ref(), cx);
    }

    /// What the sidebar row shows while a command runs.
    fn running_program(&self) -> Option<RunningProgram> {
        let block = self
            .active_token
            .as_deref()
            .and_then(|token| self.blocks.iter().find(|b| b.token == token));
        let agent = block.and_then(|b| b.agent);
        let session = block
            .and_then(|b| b.window_title.as_deref())
            .zip(agent)
            .and_then(|(title, agent)| session_name(agent.id, title));
        let command = self
            .ssh_session
            .as_ref()
            .map_or_else(|| self.running_command.clone(), |ssh| ssh.target.clone());
        self.running.then_some(RunningProgram {
            command,
            agent,
            session,
        })
    }

    fn feed_pty_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let follow = self.follows_output();
        let palette = OxideTheme::read(cx).palette;
        let mut force_notify = false;

        let decoded = String::from_utf8_lossy(bytes);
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
                        self.feed_fullscreen_parser(text.as_bytes(), &palette, cx);
                        // No command is running to report for: don't let reports pile up.
                        self.fullscreen_parser.callbacks_mut().reports.clear();
                        continue;
                    }

                    if self.ssh_session.is_some() {
                        self.feed_fullscreen_parser(text.as_bytes(), &palette, cx);
                        let raw_title = self.fullscreen_parser.callbacks_mut().window_title.take();
                        let ssh_title = raw_title.as_deref().and_then(sanitize_ssh_title);
                        let used_alt = self.fullscreen_parser.screen().alternate_screen();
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
                        self.apply_reports(cx);
                        if running_changed && self.running {
                            (self.on_running_change)(self.running_program(), cx);
                        }
                        continue;
                    }

                    let split = self.alt_screen_filter.push(&text);
                    if !split.alt.is_empty() {
                        self.feed_fullscreen_parser(split.alt.as_bytes(), &palette, cx);
                    }
                    let alt_title = self.fullscreen_parser.callbacks_mut().window_title.take();

                    let mut pending_replies = Vec::new();
                    let mut next_sync = self.sync_output;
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
                            let (replies, sync_out, has_visible) = {
                                let mut parser = oxide_core::LockExt::lock_recover(&*block.parser);
                                let (replies, sync_out) = Self::feed_parser_with_callbacks(
                                    &mut parser,
                                    split.main.as_bytes(),
                                    &palette,
                                    next_sync,
                                );
                                let has_visible = has_visible_content(parser.screen());
                                if let Some(title) = parser.callbacks_mut().window_title.take() {
                                    block.window_title = Some(title);
                                }
                                (replies, sync_out, has_visible)
                            };
                            pending_replies = replies;
                            next_sync = sync_out;
                            block.has_visible_output = has_visible;
                            block.screen_cache = None;
                            block.metrics_dirty = true;
                            block.line_cache.borrow_mut().clear();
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
                    if !pending_replies.is_empty() {
                        self.write_bytes(pending_replies, cx);
                    }
                    self.apply_reports(cx);
                    self.apply_clipboard_writes(cx);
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
                        self.scan_links(cx);
                        let mut finished_command: Option<String> = None;
                        let ended_ssh = self.ssh_session.take();
                        self.ssh_peek_blocks = false;
                        self.cancel_active_ssh_upload(cx);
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
                            let storage = &CoreGlobal::read(cx).storage;
                            update_shared_history_exit_code(
                                storage,
                                last.at,
                                &last.command,
                                exit_code,
                            );
                        }
                        self.active_token = None;
                        self.alt_screen_filter.reset();
                        self.sync_output = false;
                        self._sync_flush_task = None;
                        self.leave_fullscreen();
                        self.outcome = TerminalStatus::of_exit(exit_code);
                        self.set_running(false, String::new(), cx);
                        self.persist_terminal_state(cx);
                        if exit_code == 0
                            && finished_command.as_deref().is_some_and(is_gh_pr_mutation)
                        {
                            cx.emit(GhPrCommandFinished {
                                project_id: self.project_id,
                            });
                        }
                    }
                }
            }
        }
        if follow {
            self.scroll_handle.scroll_to_bottom();
        }
        if self.sync_output {
            if self._sync_flush_task.is_none() {
                self._sync_flush_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    let _updated = this.update(cx, |this, cx| {
                        this.sync_output = false;
                        this._sync_flush_task = None;
                        this.last_output_notify = Some(Instant::now());
                        cx.notify();
                    });
                }));
            }
        } else {
            self._sync_flush_task = None;
            let frame_window = Duration::from_millis(16);
            let since_last = self.last_output_notify.map(|t| t.elapsed());
            if force_notify || since_last.is_none_or(|d| d >= frame_window) {
                self._notify_coalesce_task = None;
                self.last_output_notify = Some(Instant::now());
                cx.notify();
            } else if self._notify_coalesce_task.is_none() {
                let remaining = frame_window.saturating_sub(since_last.unwrap_or_default());
                self._notify_coalesce_task =
                    Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                        cx.background_executor().timer(remaining).await;
                        let _updated = this.update(cx, |this, cx| {
                            this._notify_coalesce_task = None;
                            this.last_output_notify = Some(Instant::now());
                            cx.notify();
                        });
                    }));
            }
        }
    }

    /// Takes any validated write-only OSC 52 clipboard payloads and updates the OS clipboard.
    fn apply_clipboard_writes(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self
            .fullscreen_parser
            .callbacks_mut()
            .pending_clipboard
            .take()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if let Some(parser) = self.active_block_parser() {
            let mut parser = oxide_core::LockExt::lock_recover(&**parser);
            if let Some(text) = parser.callbacks_mut().pending_clipboard.take() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    /// Takes the status reports the running block's output carried, in either screen.
    fn apply_reports(&mut self, cx: &mut Context<Self>) {
        let mut reports = std::mem::take(&mut self.fullscreen_parser.callbacks_mut().reports);
        if let Some(parser) = self.active_block_parser() {
            let mut parser = oxide_core::LockExt::lock_recover(&**parser);
            reports.append(&mut parser.callbacks_mut().reports);
        }
        for report in reports {
            let was_open = self.reports.turn_open();
            self.reports.apply(report);
            match (was_open, self.reports.turn_open()) {
                (false, true) => self.turn_since = Some(SystemTime::now()),
                (true, false) => {
                    // What the turn showed is told before its end.
                    self.scan_links(cx);
                    if self.ssh_session.is_none()
                        && let Some(since) = self.turn_since
                    {
                        cx.emit(PullRequestSighting::TurnEnded { since });
                    }
                }
                _ => {}
            }
            // One at a time: a turn may start and end within one read.
            self.publish_status(cx);
        }
    }

    /// Emits the Terminal's status when it changed. A program that reports is believed; an agent
    /// CLI that reports nothing is not "working" just because it is open.
    fn publish_status(&mut self, cx: &mut Context<Self>) {
        let status = if !self.running {
            self.outcome
        } else if self.reports.heard() {
            self.reports.status()
        } else {
            let agent = self.running_program().and_then(|program| program.agent);
            let quiet_ssh = self.ssh_session.is_some();
            // An editor, pager or multiplexer on a screen of its own is waiting for the user.
            let full_screen = self.fullscreen_parser.screen().alternate_screen();
            (self.show_running && agent.is_none() && !quiet_ssh && !full_screen)
                .then_some(TerminalStatus::Working)
        };
        if status != self.status {
            self.status = status;
            cx.emit(TerminalStatusChanged(status));
        }
    }

    fn set_running(&mut self, running: bool, command: String, cx: &mut Context<Self>) {
        self.running = running;
        self.running_command = command;
        self._indicator_task = None;
        if !running {
            self.ssh_session = None;
            self.ssh_peek_blocks = false;
            self.cancel_active_ssh_upload(cx);
            self.show_running = false;
            self.refocus_composer = true;
            (self.on_running_change)(None, cx);
            self.publish_status(cx);
            return;
        }
        self.reports = Reports::default();
        self.command_since = SystemTime::now();
        self.turn_since = None;
        self.links_sighted.clear();
        self.link_scan_rows = 0;
        self.outcome = None;
        self.publish_status(cx);
        self.history_modal = None;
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
            self.cancel_active_ssh_upload(cx);
        }
        // A command line that names the agent or SSH needs no look at its processes.
        let probe = detect_cli_agent(Some(&self.running_command)).is_none()
            && matches!(
                classify_ssh_command(&self.running_command),
                SshClassification::NotSsh
            );
        self._indicator_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(RUNNING_INDICATOR_DELAY)
                .await;
            let _updated = this.update(cx, |this, cx| {
                if this.running {
                    this.show_running = true;
                    (this.on_running_change)(this.running_program(), cx);
                    this.publish_status(cx);
                    if probe {
                        this.probe_foreground_programs(cx);
                    }
                    cx.notify();
                }
            });
            if probe {
                cx.background_executor().timer(AGENT_PROCESS_RECHECK).await;
                let _updated = this.update(cx, |this, cx| this.probe_foreground_programs(cx));
            }
        }));
    }

    pub fn submit_command(
        &mut self,
        raw_command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = raw_command.trim();
        if trimmed.is_empty() || self.running || self.closed {
            return;
        }
        if trimmed == "clear" {
            self.blocks.clear();
            self.composer.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            self.persist_terminal_state(cx);
            cx.notify();
            return;
        }
        let Some(shell_id) = self.shell_id else {
            return;
        };
        let command = raw_command.trim_end_matches('\n').to_string();
        let token = self.begin_block(command.clone(), cx);
        self.composer.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.focus_handle.focus(window, cx);
        self.send_block(shell_id, command, token, cx);
    }

    /// Runs `command` as the first Command block of a Terminal whose shell is still starting: the
    /// block shows at once and is sent when the shell has started (ADR-0034, the `ssh` of an SSH
    /// host). Call it right after the view is created.
    pub(crate) fn run_first_command(&mut self, command: String, cx: &mut Context<Self>) {
        let token = self.begin_block(command.clone(), cx);
        self.first_command = Some((command, token));
    }

    /// What the view shows as soon as a command is entered, before its shell has it. Returns the
    /// block's token.
    fn begin_block(&mut self, command: String, cx: &mut Context<Self>) -> String {
        let token = format!("blk-{}-{}", self.tab_id, now_ms());
        self.blocks.push(CommandBlock::new(
            token.clone(),
            command.clone(),
            self.pty_rows,
            self.pty_cols,
        ));
        if self.blocks.len() > 24 {
            let excess = self.blocks.len() - 24;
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
        let storage = &CoreGlobal::read(cx).storage;
        record_shared_history_entry(storage, entry);

        self.active_token = Some(token.clone());
        self.history_cursor = None;
        self.history_draft = None;
        self.history_modal = None;
        self.completion = None;
        self.set_running(true, command, cx);
        self.follow_output = true;
        self.scroll_handle.scroll_to_bottom();
        self.persist_terminal_state(cx);
        cx.notify();
        token
    }

    fn send_block(
        &mut self,
        shell_id: u32,
        command: String,
        token: String,
        cx: &mut Context<Self>,
    ) {
        run_core(
            cx,
            move |core| core.run_terminal_block(shell_id, &command, &token),
            |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    this.set_running(false, String::new(), cx);
                    this.active_token = None;
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn interrupt(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.shell_id else {
            return;
        };
        run_core(cx, move |core| core.interrupt_terminal(id), |_, _, _| {}).detach();
    }

    fn resize_pty(&mut self, rows: u16, cols: u16, cx: &mut Context<Self>) {
        if rows == self.pty_rows && cols == self.pty_cols {
            return;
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
        // Running blocks resize in-place so live TUIs don't lose state; finished blocks rewrap
        // asynchronously after a short debounce so dragging never stalls the UI thread.
        let mut needs_finished_rewrap = false;
        for block in &mut self.blocks {
            if !block.ended {
                let resized = {
                    let mut parser = oxide_core::LockExt::lock_recover(&*block.parser);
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
            self.rewrap_generation = self.rewrap_generation.wrapping_add(1);
            let rewrap_gen = self.rewrap_generation;
            let target_rows = rows;
            let target_cols = cols;
            self._rewrap_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REWRAP_DEBOUNCE).await;
                let Ok(pending) = this.read_with(cx, |this, _| {
                    if this.rewrap_generation != rewrap_gen {
                        return Vec::new();
                    }
                    this.blocks
                        .iter()
                        .filter(|b| b.ended && b.wrapped_cols != target_cols)
                        .map(|b| (b.token.clone(), b.output.clone()))
                        .collect::<Vec<_>>()
                }) else {
                    return;
                };
                if pending.is_empty() {
                    return;
                }
                let rebuilt = cx
                    .background_executor()
                    .spawn(async move {
                        pending
                            .into_iter()
                            .map(|(tok, out)| {
                                (
                                    tok,
                                    build_finished_block_screen(&out, target_rows, target_cols),
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                let _updated = this.update(cx, |this, cx| {
                    if this.rewrap_generation != rewrap_gen {
                        return;
                    }
                    for (tok, (screen, has_visible, start_row, content_rows)) in rebuilt {
                        if let Some(block) = this.blocks.iter_mut().find(|b| b.token == tok) {
                            block.screen_cache = Some(Rc::new(RefCell::new(screen)));
                            block.metrics_dirty = false;
                            block.has_visible_output = has_visible;
                            block.start_row = start_row;
                            block.content_rows = content_rows;
                            block.wrapped_cols = target_cols;
                            block.line_cache.borrow_mut().clear();
                            block.selection = None;
                        }
                    }
                    cx.notify();
                });
            }));
        } else {
            self.rewrap_generation = self.rewrap_generation.wrapping_add(1);
            self._rewrap_task = None;
        }
        if let Some(sink) = &self.pty_resize_sink {
            sink(rows, cols);
        }
        let Some(id) = self.shell_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.resize_terminal(id, rows, cols),
            |_, _, _| {},
        )
        .detach();
    }

    fn request_tab_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_completion(window.window_handle(), cx);
    }

    fn request_completion(&mut self, window_handle: AnyWindowHandle, cx: &mut Context<Self>) {
        let Some(id) = self.shell_id else {
            return;
        };
        let line = self.composer.read(cx).value().to_string();
        let cursor = line.encode_utf16().count();
        let sent = line.clone();
        run_core(
            cx,
            move |core| core.complete_terminal(id, &line, cursor),
            move |this, result, cx| {
                let Ok(completion) = result else {
                    return;
                };
                // The line changed while the shell was asked: this answer is for another line.
                if this.composer.read(cx).value() != sent.as_str() {
                    return;
                }
                let items = completion.matches.into_iter().map(|m| m.text).collect();
                let Some(mut menu) = CompletionMenu::new(
                    &sent,
                    completion.replacement_index,
                    completion.replacement_length,
                    items,
                ) else {
                    return;
                };
                if menu.word_is_complete() {
                    let next = menu.next_word_line();
                    let _updated = window_handle.update(cx, |_, window, cx| {
                        this.composer.update(cx, |input, cx| {
                            set_command_line(input, next, window, cx);
                        });
                    });
                    this.request_completion(window_handle, cx);
                    return;
                }
                if menu.is_single() {
                    menu.select(0);
                }
                let next = menu.line();
                this.completion = (!menu.is_single()).then_some(menu);
                this.completion_scroll = ScrollHandle::new();
                let _updated = window_handle.update(cx, |_, window, cx| {
                    this.composer.update(cx, |input, cx| {
                        set_command_line(input, next, window, cx);
                    });
                });
                cx.notify();
            },
        )
        .detach();
    }

    /// Puts the menu's current choice in the command line.
    fn show_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.completion.as_ref().and_then(|menu| menu.selected) {
            self.completion_scroll.scroll_to_item(ix);
        }
        if let Some(line) = self.completion.as_ref().map(CompletionMenu::line) {
            self.composer.update(cx, |input, cx| {
                set_command_line(input, line, window, cx);
            });
        }
        cx.notify();
    }

    fn inline_suggestion(&self, cx: &App) -> Option<String> {
        let current = self.composer.read(cx).value();
        if current.is_empty() || current.contains('\n') {
            return None;
        }
        self.history
            .iter()
            .rev()
            .find(|entry| {
                history_matches(&entry.command, &current, true) && entry.command != current
            })
            .map(|entry| entry.command.clone())
    }

    fn check_remote_branch(&mut self, cx: &mut Context<Self>) {
        if !checks_remote(self.branch.as_ref()) {
            return;
        }
        let Some(id) = self.shell_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.check_terminal_branch_remote(id),
            |_, _, _| {},
        )
        .detach();
    }

    fn load_branches(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.shell_id else {
            return;
        };
        self.branch_loading = true;
        self.branch_error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.terminal_branches(id),
            |this, result, cx| {
                this.branch_loading = false;
                match result {
                    Ok(choices) => this.branch_choices = choices,
                    Err(err) => this.branch_error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn switch_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(id) = self.shell_id else {
            return;
        };
        self.branch_loading = true;
        self.branch_error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.switch_terminal_branch(id, &name),
            |this, result, cx| {
                this.branch_loading = false;
                if let Err(err) = result {
                    this.branch_error = Some(err.to_string());
                } else {
                    this.branch_popover_open = false;
                    this.restore_focus_on_branch_close = true;
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn filtered_branch_choices(&self, cx: &App) -> Vec<BranchChoice> {
        let query = self
            .branch_filter
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        self.branch_choices
            .iter()
            .filter(|c| query.is_empty() || c.name.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect()
    }

    /// Opens the Branch chip popover and moves keyboard focus into it when in a Git repository.
    pub fn open_branch_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.branch.is_none() || self.running || self.closed || self.shell_id.is_none() {
            return;
        }
        self.branch_popover_open = true;
        self.branch_highlight_ix = 0;
        self.restore_focus_on_branch_close = false;
        self.branch_focus_filter_on_load = true;
        self.branch_filter.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.load_branches(cx);
        self.focus_branch_popover(window, cx);
        cx.notify();
    }

    fn close_branch_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.branch_popover_open {
            self.branch_popover_open = false;
            self.restore_focus_on_branch_close = false;
            self.branch_focus_filter_on_load = false;
            self.focus_for_input(window, cx);
            cx.notify();
        }
    }

    fn focus_branch_popover(&self, window: &mut Window, cx: &mut App) {
        if !self.branch_loading && self.branch_choices.len() > BRANCH_FILTER_FROM {
            self.branch_filter
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        } else {
            self.branch_popover_focus.focus(window, cx);
        }
    }

    fn step_branch_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.filtered_branch_choices(cx).len();
        let Some(next) = crate::shared::step_list_index(self.branch_highlight_ix, len, delta)
        else {
            return;
        };
        if next != self.branch_highlight_ix {
            self.branch_highlight_ix = next;
            self.branch_scroll_handle.scroll_to_item(next);
            cx.notify();
        }
    }

    fn jump_branch_highlight(&mut self, to_end: bool, cx: &mut Context<Self>) {
        let len = self.filtered_branch_choices(cx).len();
        if len == 0 {
            return;
        }
        let next = if to_end { len - 1 } else { 0 };
        self.branch_highlight_ix = next;
        self.branch_scroll_handle.scroll_to_item(next);
        cx.notify();
    }

    fn confirm_highlighted_branch(&mut self, cx: &mut Context<Self>) {
        let shown = self.filtered_branch_choices(cx);
        if shown.is_empty() || self.branch_loading || self.running {
            return;
        }
        let ix = self.branch_highlight_ix.min(shown.len() - 1);
        let Some(choice) = shown.get(ix) else {
            return;
        };
        let st = choice_state(choice, self.branch.as_ref());
        if st.blocked.is_some() {
            return;
        }
        self.switch_branch(choice.name.clone(), cx);
    }

    fn persist_terminal_state(&self, cx: &App) {
        let storage = &CoreGlobal::read(cx).storage;
        let key = self.tab_id.to_string();
        if restore_session_enabled(storage) {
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

    fn shared_history(&self, cx: &App) -> Vec<CommandHistory> {
        let shared = load_shared_history(&CoreGlobal::read(cx).storage);
        if shared.is_empty() {
            self.history.clone()
        } else {
            merge_command_history(&self.history, &shared)
        }
    }

    fn paste_from_clipboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        allow_composer_text: bool,
    ) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        if self.ssh_session.is_some() {
            let items = clipboard_upload_items_from_entries(item.entries());
            if !items.is_empty() {
                self.start_ssh_upload(items, window, cx);
                return true;
            }
        } else {
            let paths = clipboard_paths_from_entries(item.entries());
            if !paths.is_empty() {
                self.insert_dropped_paths(&paths, window, cx);
                return true;
            }
        }
        let pty_active = self.running || self.fullscreen_parser_active();
        if let Some(text) = item.text() {
            if pty_active {
                self.paste_to_pty(&text, cx);
                return true;
            }
            if allow_composer_text {
                self.composer.update(cx, |input, cx| {
                    input.insert(&text, window, cx);
                });
                return true;
            }
            return false;
        }
        false
    }

    /// On Windows, pastes a text-only clipboard on bare `Ctrl+V` instead of letting `0x16` go to
    /// the PTY (while still passing `0x16` through when the clipboard has an image, file paths, or
    /// is empty). When idle and the composer is already focused, returns `false` so `Textarea`'s
    /// own `InputPaste` binding handles it once without double-pasting.
    fn handle_windows_ctrl_v(
        &mut self,
        windows: bool,
        keystroke: &gpui_kit::Keystroke,
        pty_active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !windows || !is_bare_ctrl_v(keystroke) {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let Some(text) = clipboard_text_only(&item) else {
            return false;
        };
        if pty_active {
            self.paste_to_pty(&text, cx);
            return true;
        }
        if !self.composer.read(cx).focus_handle(cx).is_focused(window) {
            self.composer.update(cx, |input, cx| {
                input.insert(&text, window, cx);
            });
            return true;
        }
        false
    }

    pub(crate) fn insert_dropped_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ssh_session.is_some() {
            let items: Vec<SshUploadItem> = paths
                .iter()
                .cloned()
                .map(|path| SshUploadItem {
                    path,
                    remove_after: false,
                })
                .collect();
            self.start_ssh_upload(items, window, cx);
            return;
        }
        let Some(text) = format_dropped_paths_text(paths, cfg!(windows)) else {
            return;
        };
        self.insert_dropped_text(&text, window, cx);
    }

    /// Types dropped text into the running program, or into the command line at the prompt.
    fn insert_dropped_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.running || self.fullscreen_parser_active() {
            self.paste_to_pty(text, cx);
            self.focus_handle.focus(window, cx);
        } else {
            let current = self.composer.read(cx).value().to_string();
            let next = merge_composer_dropped_text(&current, text);
            self.composer.update(cx, |input, cx| {
                set_command_line(input, next, window, cx);
            });
            self.focus_composer(window, cx);
        }
    }

    fn on_drop_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_dropped_paths(paths.paths(), window, cx);
    }

    fn on_drop_sidebar_file(
        &mut self,
        dragged: &DraggedFilePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_dropped_paths(std::slice::from_ref(&dragged.full_path), window, cx);
    }

    fn on_drop_github_link(
        &mut self,
        link: &DraggedGithubLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_dropped_text(&format!("{} ", link.url()), window, cx);
    }

    fn paste_to_pty(&mut self, text: &str, cx: &mut Context<Self>) {
        self.cancel_scroll_animations();
        self.snap_fullscreen_to_bottom(cx);
        self.mark_ssh_user_interacted();
        let bytes = encode_pty_paste(text, self.active_bracketed_paste());
        for chunk in bytes.chunks(PTY_PASTE_CHUNK_BYTES) {
            self.write_bytes(chunk.to_vec(), cx);
        }
    }

    fn cancel_active_ssh_upload(&mut self, cx: &mut Context<Self>) {
        let had_upload = self.ssh_upload.is_some();
        if let Some(upload) = self.ssh_upload.take() {
            upload.cancel.cancel();
        }
        self.ssh_upload_error = None;
        if had_upload {
            cx.emit(SshUploadChanged);
        }
    }

    pub fn set_on_open_file(&mut self, cb: OpenLocalFileCallback) {
        self.on_open_file = Some(cb);
    }

    /// Runs `command` as far as the view is concerned and shows `output` from it.
    #[cfg(test)]
    pub(crate) fn run_command_for_test(
        &mut self,
        command: &str,
        output: &str,
        cx: &mut Context<Self>,
    ) {
        let token = "blk-test".to_string();
        let mut block = CommandBlock::new(token.clone(), command.into(), 24, 80);
        block.started = true;
        self.blocks.push(block);
        self.active_token = Some(token);
        self.set_running(true, command.into(), cx);
        self.process_pty_bytes(output.as_bytes(), cx);
    }

    #[cfg(test)]
    pub(crate) fn on_open_file_for_test(&self) -> Option<OpenLocalFileCallback> {
        self.on_open_file.clone()
    }

    fn resolve_local_path_candidate(&self, raw: &str) -> Option<PathBuf> {
        if self.ssh_session.is_some() {
            return None;
        }
        let raw = strip_windows_verbatim_prefix(raw);
        let expanded = if raw == "~" || raw.starts_with("~/") {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)?;
            if raw == "~" {
                home
            } else {
                home.join(&raw[2..])
            }
        } else {
            let p = std::path::Path::new(raw.as_ref());
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                let base = self.shell_cwd.as_deref().unwrap_or(&self.cwd);
                std::path::Path::new(base).join(p)
            }
        };
        dunce::canonicalize(&expanded).ok()
    }

    pub fn cancel_ssh_upload(&mut self, cx: &mut Context<Self>) {
        let had_upload = self.ssh_upload.is_some();
        if let Some(upload) = self.ssh_upload.take() {
            upload.cancel.cancel();
        }
        if had_upload {
            cx.emit(SshUploadChanged);
        }
        cx.notify();
    }

    pub fn ssh_upload_snapshot(&self) -> Option<SshUploadStatusSnapshot> {
        let upload = self.ssh_upload.as_ref()?;
        let (file_name, file_index, file_count, bytes_sent, total_bytes) = match &upload.progress {
            Some(p) => (
                p.file_name.clone(),
                p.file_index + 1,
                p.file_count,
                p.bytes_sent,
                p.total_bytes,
            ),
            None => (upload.first_file_name.clone(), 1, upload.file_count, 0, 0),
        };
        Some(SshUploadStatusSnapshot {
            tab_id: self.tab_id,
            file_name,
            file_index,
            file_count,
            bytes_sent,
            total_bytes,
        })
    }

    fn dismiss_ssh_upload_error(&mut self, cx: &mut Context<Self>) {
        self.ssh_upload_error = None;
        cx.notify();
    }

    pub(crate) fn start_ssh_upload(
        &mut self,
        items: Vec<SshUploadItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        if self.ssh_upload.is_some() {
            for item in items {
                if item.remove_after && item.path.exists() {
                    diag::best_effort(
                        "terminal.ssh_upload: remove temp file",
                        std::fs::remove_file(&item.path),
                    );
                }
            }
            self.ssh_upload_error =
                Some("Wait for the current SSH upload to finish or cancel it first.".into());
            cx.notify();
            return;
        }
        self.ssh_upload_error = None;
        let ssh_command = self.running_command.clone();
        let core = CoreGlobal::read(cx).core.clone();
        let cancel = SshUploadCancel::new();
        let cancel_bg = cancel.clone();
        let cancel_ui = cancel.clone();
        let file_count = items.len();
        let first_file_name = items[0]
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        let latest_progress: Arc<std::sync::Mutex<Option<SshUploadProgress>>> =
            Arc::new(std::sync::Mutex::new(None));
        let progress_bg = Arc::clone(&latest_progress);
        let progress_ui = Arc::clone(&latest_progress);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_bg = Arc::clone(&done);
        let done_ui = Arc::clone(&done);

        let bg_task = cx.background_executor().spawn(async move {
            let res = core.upload_ssh_files(&ssh_command, &items, &cancel_bg, |progress| {
                *progress_bg.lock_recover() = Some(progress);
            });
            done_bg.store(true, std::sync::atomic::Ordering::Release);
            res
        });

        let task = cx.spawn(async move |this, cx: &mut AsyncApp| {
            while !done_ui.load(std::sync::atomic::Ordering::Acquire) {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                let snapshot = progress_ui.lock_recover().clone();
                if let Some(progress) = snapshot {
                    let _updated = this.update(cx, |this, cx| {
                        if let Some(upload) = &mut this.ssh_upload {
                            upload.progress = Some(progress);
                            cx.emit(SshUploadChanged);
                            cx.notify();
                        }
                    });
                }
            }
            let res = bg_task.await;
            let _updated = this.update(cx, |this, cx| {
                this.ssh_upload = None;
                cx.emit(SshUploadChanged);
                if cancel_ui.is_cancelled() || this.ssh_session.is_none() {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(remote_paths) => {
                        let pathbufs: Vec<PathBuf> =
                            remote_paths.into_iter().map(PathBuf::from).collect();
                        if let Some(text) = format_dropped_paths_text(&pathbufs, false) {
                            this.paste_to_pty(&text, cx);
                        }
                    }
                    Err(err) => {
                        this.ssh_upload_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        });

        self.ssh_upload = Some(ActiveSshUpload {
            cancel,
            progress: None,
            file_count,
            first_file_name,
            _task: task,
        });
        cx.emit(SshUploadChanged);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn set_composer_from_history(
        &mut self,
        cmd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigating_history = true;
        self.composer.update(cx, |input, cx| {
            set_command_line(input, cmd, window, cx);
        });
        self.navigating_history = false;
    }

    fn step_history_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = deduplicate_history(&self.history);
        if entries.is_empty() {
            return;
        }
        let next = match self.history_cursor {
            None => {
                self.history_draft = Some(self.composer.read(cx).value().to_string());
                0
            }
            Some(ix) => (ix + 1).min(entries.len() - 1),
        };
        self.history_cursor = Some(next);
        let cmd = entries[next].command.clone();
        self.set_composer_from_history(cmd, window, cx);
        cx.notify();
    }

    fn step_history_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.history_cursor else {
            return;
        };
        if ix > 0 {
            let entries = deduplicate_history(&self.history);
            let next = ix - 1;
            self.history_cursor = Some(next);
            if let Some(entry) = entries.get(next) {
                self.set_composer_from_history(entry.command.clone(), window, cx);
            }
        } else {
            self.history_cursor = None;
            let draft = self.history_draft.take().unwrap_or_default();
            self.set_composer_from_history(draft, window, cx);
        }
        cx.notify();
    }

    fn close_history_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_modal.take().is_some() {
            self.focus_for_input(window, cx);
            cx.notify();
        }
    }

    fn open_history_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_modal.is_some() {
            return;
        }
        self.completion = None;
        let view_pick = cx.entity();
        let view_dismiss = cx.entity();
        let history = self.shared_history(cx);
        let tab_id = self.tab_id;
        let modal = cx.new(|cx| {
            TerminalHistoryModal::new(
                tab_id,
                &history,
                Rc::new(move |cmd, run_immediately, window, cx| {
                    view_pick.update(cx, |this, cx| {
                        this.history_modal = None;
                        this.history_cursor = None;
                        this.history_draft = None;
                        if run_immediately {
                            this.submit_command(&cmd, window, cx);
                        } else {
                            this.composer.update(cx, |input, cx| {
                                set_command_line(input, cmd, window, cx);
                            });
                            this.focus_composer(window, cx);
                        }
                        cx.notify();
                    });
                }),
                Rc::new(move |window, cx| {
                    view_dismiss.update(cx, |this, cx| {
                        this.close_history_modal(window, cx);
                    });
                }),
                window,
                cx,
            )
        });
        self.history_modal = Some(modal);
        cx.notify();
    }

    fn handle_scroll_jump_key(
        &mut self,
        key: &str,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        if fullscreen {
            let line_h = self.current_terminal_line_height(cx);
            let page_px = (f32::from(self.pty_rows) * line_h).max(line_h * 4.0) * 0.9;
            let max_px = self.max_fullscreen_scroll_px(line_h);
            match key {
                "pageup" => {
                    self.fullscreen_scroll_ease.push(page_px, now);
                }
                "pagedown" => {
                    self.fullscreen_scroll_ease.push(-page_px, now);
                }
                "home" => {
                    self.fullscreen_scroll_ease
                        .set_target(max_px - self.fullscreen_scroll_offset_px, now);
                }
                "end" => {
                    self.fullscreen_scroll_ease
                        .set_target(-self.fullscreen_scroll_offset_px, now);
                }
                _ => return,
            }
            if cx.reduce_motion() {
                if let Some(delta_px) = self.fullscreen_scroll_ease.drain_all() {
                    let next = (self.fullscreen_scroll_offset_px + delta_px).clamp(0.0, max_px);
                    self.fullscreen_scroll_offset_px = next;
                    cx.notify();
                }
            } else {
                self.schedule_scroll_tick(ScrollTarget::Fullscreen, window, cx);
            }
        } else {
            let viewport_h = f32::from(self.scroll_handle.bounds().size.height).max(200.0);
            let cur_y = f32::from(self.scroll_handle.offset().y);
            let max_y = f32::from(self.scroll_handle.max_offset().y).max(0.0);
            match key {
                "pageup" => {
                    self.follow_output = false;
                    self.inline_scroll_ease.push(viewport_h * 0.9, now);
                }
                "pagedown" => {
                    self.inline_scroll_ease.push(-viewport_h * 0.9, now);
                    if cur_y - viewport_h * 0.9 <= -max_y + 4.0 {
                        self.follow_output = true;
                    }
                }
                "home" => {
                    self.follow_output = false;
                    self.inline_scroll_ease.set_target(0.0 - cur_y, now);
                }
                "end" => {
                    self.follow_output = true;
                    self.inline_scroll_ease.set_target(-max_y - cur_y, now);
                }
                _ => return,
            }
            if cx.reduce_motion() {
                if let Some(delta_y) = self.inline_scroll_ease.drain_all() {
                    let cur = self.scroll_handle.offset();
                    let next_y = (f32::from(cur.y) + delta_y).clamp(-max_y, 0.0);
                    self.scroll_handle.set_offset(point(cur.x, px(next_y)));
                    if next_y <= -max_y + 4.0 {
                        self.follow_output = true;
                    }
                    cx.notify();
                }
            } else {
                self.schedule_scroll_tick(ScrollTarget::Inline, window, cx);
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_modal.is_some() {
            return;
        }
        let m = &event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if key == "escape"
            && !m.control
            && !m.alt
            && !m.platform
            && !m.shift
            && self.link_hint.take().is_some()
        {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let parser_active = self.fullscreen_parser_active();

        if (m.platform || (m.control && m.shift))
            && !m.alt
            && key.eq_ignore_ascii_case("c")
            && self.copy_selection(cx)
        {
            cx.stop_propagation();
            return;
        }

        let is_paste_shortcut =
            ((m.platform || (m.control && m.shift)) && !m.alt && key.eq_ignore_ascii_case("v"))
                || (m.shift && !m.control && !m.alt && !m.platform && key == "insert");
        if is_paste_shortcut {
            let pty_active = self.running || parser_active;
            let allow_composer_text = (m.control && m.shift) || (m.shift && key == "insert");
            if self.paste_from_clipboard(window, cx, allow_composer_text) || pty_active {
                cx.stop_propagation();
                return;
            }
        }

        if self.handle_windows_ctrl_v(
            cfg!(windows),
            &event.keystroke,
            self.running || parser_active,
            window,
            cx,
        ) {
            cx.stop_propagation();
            return;
        }

        if m.shift
            && !m.control
            && !m.alt
            && !m.platform
            && matches!(key, "pageup" | "pagedown" | "home" | "end")
        {
            let fullscreen = self.is_fullscreen_viewport();
            if !fullscreen || !self.fullscreen_parser.screen().alternate_screen() {
                self.handle_scroll_jump_key(key, fullscreen, window, cx);
                cx.stop_propagation();
                return;
            }
        }

        // Terminal priority: Ctrl+C sends 0x03 to the PTY so programs (like Antigravity) can
        // handle single/double Ctrl+C themselves; the Interrupt button force-stops if needed.
        if m.control
            && !m.platform
            && !m.alt
            && !m.shift
            && key.eq_ignore_ascii_case("c")
            && (self.running || parser_active)
        {
            self.cancel_scroll_animations();
            self.snap_fullscreen_to_bottom(cx);
            self.mark_ssh_user_interacted();
            let bytes = if (self.active_kitty_keyboard_flags() & KITTY_DISAMBIGUATE) != 0 {
                b"\x1b[99;5u".to_vec()
            } else {
                vec![0x03]
            };
            self.write_bytes(bytes, cx);
            cx.stop_propagation();
            return;
        }

        if m.control
            && !m.platform
            && !m.alt
            && !m.shift
            && key.eq_ignore_ascii_case("l")
            && !self.running
            && !parser_active
        {
            self.blocks.clear();
            self.persist_terminal_state(cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }

        let history_shortcut = if cfg!(target_os = "macos") {
            m.platform && !m.control && !m.alt && !m.shift
        } else {
            m.control && !m.platform && !m.alt && !m.shift
        };
        if history_shortcut && key.eq_ignore_ascii_case("r") && !self.running && !parser_active {
            self.open_history_modal(window, cx);
            cx.stop_propagation();
            return;
        }

        // Let active Global/Terminal shortcuts (e.g. F6, Mod+Shift+..., Terminal zoom, New
        // Terminal) reach GPUI's keybinding dispatcher instead of `translate_pty_key`.
        if let Some(shortcuts) = cx.try_global::<ShortcutsGlobal>() {
            let is_mac = cfg!(target_os = "macos");
            let matches_shortcut = crate::shortcuts::SHORTCUT_SPECS
                .iter()
                .filter(|spec| spec.scope != crate::shortcuts::ShortcutScope::Code)
                .any(|spec| {
                    ParsedShortcut::parse(shortcuts.binding(spec.id)).is_some_and(|mut parsed| {
                        let allowed_in_terminal = !parsed.is_terminal_conflict(is_mac)
                            || shortcuts.is_explicit_override(spec.id)
                            || spec.id == ShortcutActionId::NewTerminalPicker;
                        if !allowed_in_terminal {
                            return false;
                        }
                        if parsed.matches_keystroke(&event.keystroke, is_mac) {
                            return true;
                        }
                        if spec.id == ShortcutActionId::TerminalZoomIn
                            && parsed.key == "+"
                            && !parsed.shift
                        {
                            for (alt_key, alt_shift) in [("=", false), ("=", true), ("+", true)] {
                                parsed.key = alt_key.to_string();
                                parsed.shift = alt_shift;
                                if parsed.matches_keystroke(&event.keystroke, is_mac) {
                                    return true;
                                }
                            }
                        }
                        false
                    })
                });
            if matches_shortcut {
                return;
            }
        }

        if (self.running || parser_active)
            && let Some(bytes) = translate_pty_key(
                event,
                self.active_application_cursor(),
                window.capslock().on,
                self.active_kitty_keyboard_flags(),
            )
        {
            self.cancel_scroll_animations();
            self.snap_fullscreen_to_bottom(cx);
            self.mark_ssh_user_interacted();
            self.write_bytes(bytes, cx);
            self.follow_output = true;
            self.scroll_handle.scroll_to_bottom();
            cx.stop_propagation();
            return;
        }

        if !key.is_empty() {
            self.cancel_scroll_animations();
        }

        if key == "right"
            && !m.control
            && !m.platform
            && !m.alt
            && let Some(suggestion) = self.inline_suggestion(cx)
        {
            self.composer.update(cx, |input, cx| {
                set_command_line(input, suggestion, window, cx);
            });
            cx.stop_propagation();
            return;
        }

        if (key == "up" || key == "down")
            && !m.control
            && !m.platform
            && !m.alt
            && let Some(menu) = self.completion.as_mut()
        {
            menu.step(key == "up");
            self.show_completion(window, cx);
            cx.stop_propagation();
            return;
        }

        if key == "up" && !m.control && !m.platform && !m.alt && !self.history.is_empty() {
            self.step_history_up(window, cx);
            cx.stop_propagation();
            return;
        }

        if key == "down" && !m.control && !m.platform && !m.alt && self.history_cursor.is_some() {
            self.step_history_down(window, cx);
            cx.stop_propagation();
        }
    }

    /// Tab completes the command line, or goes to the running program; Shift+Tab goes to the
    /// program only. Neither moves focus out of the Terminal.
    fn on_tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.running || self.fullscreen_parser_active() {
            self.cancel_scroll_animations();
            self.snap_fullscreen_to_bottom(cx);
            let bytes = if back {
                if (self.active_kitty_keyboard_flags() & KITTY_DISAMBIGUATE) != 0 {
                    b"\x1b[9;2u".to_vec()
                } else {
                    b"\x1b[Z".to_vec()
                }
            } else {
                b"\t".to_vec()
            };
            self.write_bytes(bytes, cx);
            self.follow_output = true;
            self.scroll_handle.scroll_to_bottom();
        } else if let Some(menu) = self.completion.as_mut() {
            menu.step(back);
            self.show_completion(window, cx);
        } else if !back {
            // Tab completes the word being typed, or lists what can come next when there is
            // none yet; the suggested command shown after the cursor is the Right arrow's.
            self.request_tab_completion(window, cx);
        }
    }

    fn copy_selection(&self, cx: &mut App) -> bool {
        if self.is_fullscreen_viewport() {
            if let Some(sel) = self.fullscreen_selection {
                let mut screen = self.fullscreen_parser.screen().clone();
                let text = selected_text(&mut screen, sel);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    return true;
                }
            }
            return false;
        }
        for block in &self.blocks {
            if let Some(sel) = block.selection {
                let mut screen = oxide_core::LockExt::lock_recover(&*block.parser)
                    .screen()
                    .clone();
                let text = selected_text(&mut screen, sel);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    return true;
                }
            }
        }
        false
    }

    fn copy_block(&self, token: &str, cx: &mut App) {
        if let Some(block) = self.blocks.iter().find(|b| b.token == token) {
            let text = block_command_and_output(block);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn copy_block_output(&self, token: &str, cx: &mut App) {
        if let Some(block) = self.blocks.iter().find(|b| b.token == token) {
            let text = block_output_text(block);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn render_prompt_context(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = branch_chip_view(self.branch.as_ref());
        let palette = OxideTheme::read(cx).palette;
        let mono = cx.theme().mono_font_family.clone();
        let view_entity = cx.entity();
        let choices = if self.branch_popover_open {
            self.branch_choices.clone()
        } else {
            Vec::new()
        };
        let branch_loading = self.branch_loading;
        let branch_error = self.branch_error.clone();
        let current_branch = self.branch.clone();
        let is_running = self.running;
        let trigger_disabled = self.running || self.closed || self.shell_id.is_none();
        let filter_state = self.branch_filter.clone();
        let popover_open = self.branch_popover_open;
        let popover_focus = self.branch_popover_focus.clone();
        let branch_highlight_ix = self.branch_highlight_ix;
        let branch_scroll_handle = self.branch_scroll_handle.clone();

        h_flex()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .items_center()
            .child(
                h_flex()
                    .min_w_0()
                    .h(px(20.))
                    .px(px(7.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .child(
                        Icon::new(IconName::Folder)
                            .with_size(px(12.))
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(px(11.))
                            .text_color(palette.text_muted)
                            .child(self.cwd.clone()),
                    ),
            )
            .when_some(chip, |row, chip| {
                let tone = branch_tone_color(chip.state.tone, &palette);
                let border = tone.map_or(palette.border, |t| mix_hsla(palette.border, t, 0.6));
                let is_gone = chip.state.tone == BranchTone::Gone;
                let view_for_switch = view_entity.clone();
                let view_for_toggle = view_entity.clone();
                let view_for_keys = view_entity.clone();
                let popover_focus_content = popover_focus.clone();
                let mono_menu = mono.clone();
                row.child(
                    Popover::new("terminal-branch-popover")
                        .track_focus(&popover_focus)
                        .open(popover_open)
                        .on_open_change(move |open, window, cx| {
                            view_for_toggle.update(cx, |this, cx| {
                                this.branch_popover_open = *open;
                                if *open {
                                    this.branch_highlight_ix = 0;
                                    this.restore_focus_on_branch_close = false;
                                    this.branch_focus_filter_on_load = true;
                                    this.load_branches(cx);
                                    this.focus_branch_popover(window, cx);
                                } else {
                                    this.branch_focus_filter_on_load = false;
                                    this.focus_for_input(window, cx);
                                }
                                cx.notify();
                            });
                        })
                        .w(px(440.))
                        .p(px(8.))
                        .trigger(
                            Button::new("terminal-branch-chip")
                                .outline()
                                .xsmall()
                                .disabled(trigger_disabled)
                                .h(px(20.))
                                .px(px(7.))
                                .border_color(border)
                                .tooltip(format!("{}\nClick to switch branch", chip.summary))
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .gap(px(5.))
                                        .items_center()
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(
                                            Icon::new(if chip.detached {
                                                LucideIcon::GitCommitHorizontal
                                            } else {
                                                LucideIcon::GitBranch
                                            })
                                            .with_size(px(12.))
                                            .text_color(tone.unwrap_or(palette.text_muted)),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .max_w(px(180.))
                                                .truncate()
                                                .font_family(mono.clone())
                                                .text_color(tone.unwrap_or(palette.text))
                                                .when(is_gone, |d| d.line_through())
                                                .child(chip.label.clone()),
                                        )
                                        .children(chip.badges.into_iter().map(|badge| {
                                            let color = match badge.kind {
                                                BranchBadgeKind::Operation
                                                | BranchBadgeKind::Gone => palette.warning,
                                                BranchBadgeKind::Added => palette.success,
                                                BranchBadgeKind::Removed => palette.error,
                                                BranchBadgeKind::Ahead
                                                | BranchBadgeKind::Behind
                                                | BranchBadgeKind::BehindDefault => {
                                                    palette.text_muted
                                                }
                                            };
                                            div().flex_none().text_color(color).child(badge.text)
                                        })),
                                ),
                        )
                        .content(move |_, _window, cx| {
                            let query = filter_state.read(cx).value().trim().to_ascii_lowercase();
                            let shown: Vec<&BranchChoice> = choices
                                .iter()
                                .filter(|c| {
                                    query.is_empty() || c.name.to_ascii_lowercase().contains(&query)
                                })
                                .collect();
                            let nothing_shown = shown.is_empty();
                            let active_highlight_ix = if nothing_shown {
                                0
                            } else {
                                branch_highlight_ix.min(shown.len() - 1)
                            };
                            let rows = shown.into_iter().enumerate().map(|(ix, choice)| {
                                let st = choice_state(choice, current_branch.as_ref());
                                let blocked = is_running || st.blocked.is_some();
                                let selected = current_branch.as_ref().is_some_and(|b| {
                                    b.name.as_deref() == Some(choice.name.as_str())
                                });
                                let highlighted = !branch_loading && ix == active_highlight_ix;
                                let tone = branch_tone_color(st.tone, &palette);
                                let name_color = match tone {
                                    Some(t) => t,
                                    None if selected => palette.text_bright,
                                    None => palette.text,
                                };
                                let branch_name = choice.name.clone();
                                let view_sw = view_for_switch.clone();
                                h_flex()
                                    .id(("branch-choice", ix))
                                    .test_support()
                                    .w_full()
                                    .min_w_0()
                                    .min_h(px(28.))
                                    .px(px(6.))
                                    .gap(px(8.))
                                    .items_center()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(if highlighted {
                                        palette.focus_ring
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .when(selected, |el| el.bg(palette.element))
                                    .when(highlighted, |el| el.bg(palette.element_hover))
                                    .when(!blocked, |el| {
                                        el.cursor_pointer()
                                            .hover(|s| s.bg(palette.element_hover))
                                            .active(|s| s.bg(palette.element_active))
                                            .on_click(move |_, _, cx| {
                                                view_sw.update(cx, |this, cx| {
                                                    this.switch_branch(branch_name.clone(), cx);
                                                });
                                            })
                                    })
                                    .when(blocked, |el| el.opacity(0.55))
                                    .child(div().flex_none().w(px(14.)).when(selected, |d| {
                                        d.child(
                                            Icon::new(IconName::Check)
                                                .with_size(px(14.))
                                                .text_color(palette.text_accent),
                                        )
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(mono_menu.clone())
                                            .text_size(px(12.))
                                            .text_color(name_color)
                                            .when(selected, |d| d.font_semibold())
                                            .when(st.tone == BranchTone::Gone, |d| d.line_through())
                                            .child(choice.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .pl(px(8.))
                                            .text_size(px(11.))
                                            .text_color(tone.unwrap_or(palette.text_disabled))
                                            .opacity(0.85)
                                            .child(st.text),
                                    )
                            });
                            let v_up = view_for_keys.clone();
                            let v_down = view_for_keys.clone();
                            let v_enter = view_for_keys.clone();
                            let v_esc = view_for_keys.clone();
                            let v_key = view_for_keys.clone();
                            let filter_for_keys = filter_state.clone();
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .gap(px(8.))
                                .track_focus(&popover_focus_content)
                                .capture_action(move |_: &MoveUp, _, cx| {
                                    v_up.update(cx, |this, cx| this.step_branch_highlight(-1, cx));
                                    cx.stop_propagation();
                                })
                                .capture_action(move |_: &MoveDown, _, cx| {
                                    v_down.update(cx, |this, cx| this.step_branch_highlight(1, cx));
                                    cx.stop_propagation();
                                })
                                .capture_action(move |_: &InputEnter, _, cx| {
                                    v_enter.update(cx, |this, cx| {
                                        this.confirm_highlighted_branch(cx);
                                    });
                                    cx.stop_propagation();
                                })
                                .capture_action(move |_: &InputEscape, window, cx| {
                                    v_esc.update(cx, |this, cx| {
                                        this.close_branch_popover(window, cx);
                                    });
                                    cx.stop_propagation();
                                })
                                .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                                    let m = &ev.keystroke.modifiers;
                                    if m.control || m.alt || m.platform {
                                        return;
                                    }
                                    match ev.keystroke.key.as_str() {
                                        "up" => {
                                            v_key.update(cx, |this, cx| {
                                                this.step_branch_highlight(-1, cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        "down" => {
                                            v_key.update(cx, |this, cx| {
                                                this.step_branch_highlight(1, cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        "home" => {
                                            let filter_has_text = filter_for_keys
                                                .read(cx)
                                                .focus_handle(cx)
                                                .is_focused(window)
                                                && !filter_for_keys.read(cx).value().is_empty();
                                            if !filter_has_text {
                                                v_key.update(cx, |this, cx| {
                                                    this.jump_branch_highlight(false, cx);
                                                });
                                                cx.stop_propagation();
                                            }
                                        }
                                        "end" => {
                                            let filter_has_text = filter_for_keys
                                                .read(cx)
                                                .focus_handle(cx)
                                                .is_focused(window)
                                                && !filter_for_keys.read(cx).value().is_empty();
                                            if !filter_has_text {
                                                v_key.update(cx, |this, cx| {
                                                    this.jump_branch_highlight(true, cx);
                                                });
                                                cx.stop_propagation();
                                            }
                                        }
                                        "enter" => {
                                            v_key.update(cx, |this, cx| {
                                                this.confirm_highlighted_branch(cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        "escape" => {
                                            v_key.update(cx, |this, cx| {
                                                this.close_branch_popover(window, cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        _ => {}
                                    }
                                })
                                .when_some(branch_error.as_ref(), |col, err| {
                                    col.child(
                                        h_flex()
                                            .items_start()
                                            .gap(px(8.))
                                            .px(px(10.))
                                            .py(px(8.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(mix_hsla(
                                                palette.border,
                                                palette.error,
                                                0.45,
                                            ))
                                            .bg(palette.error.opacity(0.10))
                                            .text_size(px(12.))
                                            .text_color(mix_hsla(
                                                palette.text_bright,
                                                palette.error,
                                                0.7,
                                            ))
                                            .child(
                                                Icon::new(IconName::TriangleAlert)
                                                    .with_size(px(14.))
                                                    .text_color(palette.error),
                                            )
                                            .child(div().flex_1().min_w_0().child(err.clone())),
                                    )
                                })
                                .when(branch_loading, |col| {
                                    col.when(branch_error.is_none(), |col| {
                                        col.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(4.))
                                                .text_size(px(12.))
                                                .text_color(palette.text_muted)
                                                .child("Loading branches…"),
                                        )
                                    })
                                })
                                .when(!branch_loading, |col| {
                                    col.when(choices.len() > BRANCH_FILTER_FROM, |col| {
                                        col.child(Input::new(&filter_state).small())
                                    })
                                    .child(
                                        v_flex()
                                            .id("terminal-branch-choices")
                                            .max_h(px(260.))
                                            .track_scroll(&branch_scroll_handle)
                                            .overflow_y_scrollbar()
                                            .gap(px(1.))
                                            .children(rows),
                                    )
                                    .when(
                                        nothing_shown,
                                        |col| {
                                            col.child(
                                                div()
                                                    .px(px(6.))
                                                    .py(px(4.))
                                                    .text_size(px(12.))
                                                    .text_color(palette.text_muted)
                                                    .child("No branch matches."),
                                            )
                                        },
                                    )
                                })
                        }),
                )
            })
    }
}

/// The colour of a branch state, the same in the chip and the branch list; `None` for a branch
/// with nothing to report, which keeps the plain text colour.
fn branch_tone_color(tone: BranchTone, palette: &OxidePalette) -> Option<Hsla> {
    match tone {
        BranchTone::Operation => Some(palette.error),
        BranchTone::Dirty => Some(palette.warning),
        BranchTone::Behind => Some(palette.hint),
        BranchTone::Ahead => Some(palette.success),
        BranchTone::Gone | BranchTone::Remote | BranchTone::Local | BranchTone::Elsewhere => {
            Some(palette.text_muted)
        }
        BranchTone::Clean => None,
    }
}

/// One row of the command line's history or completion menu.
fn menu_option(id: (&'static str, usize), selected: bool, palette: &OxidePalette) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
        .w_full()
        .h(px(24.))
        .px(px(6.))
        .gap(px(12.))
        .items_center()
        .rounded(px(3.))
        .cursor_pointer()
        .text_color(if selected {
            palette.text_bright
        } else {
            palette.text
        })
        .active(|s| s.bg(palette.element_active))
        .when(selected, |el| el.bg(palette.text_bright.opacity(0.10)))
        .when(!selected, |el| {
            el.hover(|s| s.bg(palette.text_bright.opacity(0.05)))
        })
}

fn xterm_modifier_code(m: &gpui_kit::Modifiers) -> Option<u8> {
    let code = 1 + u8::from(m.shift) + if m.alt { 2 } else { 0 } + if m.control { 4 } else { 0 };
    (code > 1).then_some(code)
}

fn kitty_csi_u(codepoint: u32, mod_code: Option<u8>) -> Vec<u8> {
    match mod_code {
        Some(m) => format!("\x1b[{codepoint};{m}u").into_bytes(),
        None => format!("\x1b[{codepoint}u").into_bytes(),
    }
}

fn translate_pty_key(
    event: &KeyDownEvent,
    app_cursor: bool,
    capslock: bool,
    kitty_flags: u8,
) -> Option<Vec<u8>> {
    let m = &event.keystroke.modifiers;
    let key = event.keystroke.key.as_str();
    let kitty_disambiguate = (kitty_flags & KITTY_DISAMBIGUATE) != 0;
    let mod_code = xterm_modifier_code(m);

    // On macOS non-US layouts (e.g. Italian Option++ -> ']'), Option composes a
    // printable ASCII symbol into `key_char` while `key` remains the base keycap.
    if m.alt
        && !m.platform
        && !m.control
        && key.len() == 1
        && let Some(kc) = event.keystroke.key_char.as_deref()
        && kc.len() == 1
        && kc.is_ascii()
        && !kc.as_bytes()[0].is_ascii_control()
        && !kc.eq_ignore_ascii_case(key)
    {
        if cfg!(target_os = "macos") {
            return Some(kc.as_bytes().to_vec());
        }
        if !kitty_disambiguate {
            let mut out = vec![0x1b];
            out.extend_from_slice(kc.as_bytes());
            return Some(out);
        }
    }

    if kitty_disambiguate && !m.platform {
        match key {
            "escape" => return Some(kitty_csi_u(27, mod_code)),
            "enter" if mod_code.is_some() => return Some(kitty_csi_u(13, mod_code)),
            "tab" if mod_code.is_some() => return Some(kitty_csi_u(9, mod_code)),
            "backspace" if mod_code.is_some() => return Some(kitty_csi_u(127, mod_code)),
            "f3" if mod_code.is_some() => {
                if let Some(mc) = mod_code {
                    return Some(format!("\x1b[13;{mc}~").into_bytes());
                }
            }
            _ => {}
        }
        if m.control || m.alt {
            if matches!(key, "space" | " ") {
                return Some(kitty_csi_u(u32::from(b' '), mod_code));
            }
            let mut chars = key.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let cp = u32::from(ch.to_ascii_lowercase());
                return Some(kitty_csi_u(cp, mod_code));
            }
        }
    }

    if m.control && !m.platform && !m.alt {
        if key.len() == 1 {
            let byte = key.as_bytes()[0].to_ascii_lowercase();
            if byte.is_ascii_lowercase() {
                return Some(vec![byte - b'a' + 1]);
            }
        }
        match key {
            "space" | " " => return Some(vec![0x00]),
            "[" => return Some(vec![0x1b]),
            "\\" => return Some(vec![0x1c]),
            "]" => return Some(vec![0x1d]),
            "6" | "^" => return Some(vec![0x1e]),
            "-" | "_" | "/" => return Some(vec![0x1f]),
            "backspace" => return Some(vec![0x08]),
            _ => {}
        }
    }
    if m.control && m.alt && !m.platform && key == "backspace" {
        return Some(b"\x1b\x08".to_vec());
    }
    if m.alt && !m.platform && !m.control {
        match key {
            "enter" => return Some(b"\x1b\r".to_vec()),
            "backspace" => return Some(b"\x1b\x7f".to_vec()),
            _ if key.len() == 1 => {
                // On macOS non-US layouts (e.g. Italian Option++ -> ']'), Option composes a
                // printable ASCII symbol into `key_char` while `key` remains the base keycap.
                if let Some(kc) = event.keystroke.key_char.as_deref()
                    && kc.len() == 1
                    && kc.is_ascii()
                    && !kc.as_bytes()[0].is_ascii_control()
                    && !kc.eq_ignore_ascii_case(key)
                {
                    if cfg!(target_os = "macos") {
                        return Some(kc.as_bytes().to_vec());
                    }
                    let mut out = vec![0x1b];
                    out.extend_from_slice(kc.as_bytes());
                    return Some(out);
                }
                let mut out = vec![0x1b];
                out.extend_from_slice(key.as_bytes());
                return Some(out);
            }
            _ => {}
        }
    }
    if !m.platform
        && let Some(mod_code) = xterm_modifier_code(m)
    {
        let csi_one_suffix = match key {
            "up" => Some('A'),
            "down" => Some('B'),
            "right" => Some('C'),
            "left" => Some('D'),
            "end" => Some('F'),
            "home" => Some('H'),
            "f1" => Some('P'),
            "f2" => Some('Q'),
            "f3" => Some('R'),
            "f4" => Some('S'),
            _ => None,
        };
        if let Some(ch) = csi_one_suffix {
            return Some(format!("\x1b[1;{mod_code}{ch}").into_bytes());
        }
        let tilde_code = match key {
            "insert" => Some(2),
            "delete" => Some(3),
            "pageup" => Some(5),
            "pagedown" => Some(6),
            "f5" => Some(15),
            "f6" => Some(17),
            "f7" => Some(18),
            "f8" => Some(19),
            "f9" => Some(20),
            "f10" => Some(21),
            "f11" => Some(23),
            "f12" => Some(24),
            _ => None,
        };
        if let Some(code) = tilde_code {
            return Some(format!("\x1b[{code};{mod_code}~").into_bytes());
        }
    }
    if m.shift && !m.control && !m.alt && !m.platform && key == "enter" {
        return Some(b"\x1b\r".to_vec());
    }
    if m.shift && key == "tab" {
        return Some(b"\x1b[Z".to_vec());
    }
    match key {
        "enter" => Some(b"\r".to_vec()),
        "backspace" => Some(vec![0x7f]),
        "tab" => Some(b"\t".to_vec()),
        "escape" => Some(vec![0x1b]),
        "up" => Some(if app_cursor { b"\x1bOA" } else { b"\x1b[A" }.to_vec()),
        "down" => Some(if app_cursor { b"\x1bOB" } else { b"\x1b[B" }.to_vec()),
        "right" => Some(if app_cursor { b"\x1bOC" } else { b"\x1b[C" }.to_vec()),
        "left" => Some(if app_cursor { b"\x1bOD" } else { b"\x1b[D" }.to_vec()),
        "home" => Some(if app_cursor { b"\x1bOH" } else { b"\x1b[H" }.to_vec()),
        "end" => Some(if app_cursor { b"\x1bOF" } else { b"\x1b[F" }.to_vec()),
        "pageup" => Some(b"\x1b[5~".to_vec()),
        "pagedown" => Some(b"\x1b[6~".to_vec()),
        "delete" => Some(b"\x1b[3~".to_vec()),
        "insert" => Some(b"\x1b[2~".to_vec()),
        "f1" => Some(b"\x1bOP".to_vec()),
        "f2" => Some(b"\x1bOQ".to_vec()),
        "f3" => Some(b"\x1bOR".to_vec()),
        "f4" => Some(b"\x1bOS".to_vec()),
        "f5" => Some(b"\x1b[15~".to_vec()),
        "f6" => Some(b"\x1b[17~".to_vec()),
        "f7" => Some(b"\x1b[18~".to_vec()),
        "f8" => Some(b"\x1b[19~".to_vec()),
        "f9" => Some(b"\x1b[20~".to_vec()),
        "f10" => Some(b"\x1b[21~".to_vec()),
        "f11" => Some(b"\x1b[23~".to_vec()),
        "f12" => Some(b"\x1b[24~".to_vec()),
        _ => event.keystroke.key_char.as_ref().map(|s| {
            if capslock && !m.shift && !m.control && !m.platform && !m.alt {
                s.to_uppercase().into_bytes()
            } else {
                s.as_bytes().to_vec()
            }
        }),
    }
}

/// Preserves strict FIFO keystroke order when dispatching PTY writes to the background executor.
struct PtyWriteQueue {
    id: u32,
    pending: std::sync::Mutex<std::collections::VecDeque<Vec<u8>>>,
    draining: std::sync::atomic::AtomicBool,
}

impl PtyWriteQueue {
    fn new(id: u32) -> Self {
        Self {
            id,
            pending: std::sync::Mutex::new(std::collections::VecDeque::new()),
            draining: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn enqueue(self: &Arc<Self>, bytes: Vec<u8>, core: Arc<oxide_core::Core>, cx: &App) {
        if bytes.is_empty() {
            return;
        }
        oxide_core::LockExt::lock_recover(&self.pending).push_back(bytes);
        if self
            .draining
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let queue = Arc::clone(self);
        cx.background_executor()
            .spawn(async move {
                loop {
                    let next = oxide_core::LockExt::lock_recover(&queue.pending).pop_front();
                    if let Some(chunk) = next {
                        diag::best_effort("write terminal", core.write_terminal(queue.id, &chunk));
                        continue;
                    }
                    queue
                        .draining
                        .store(false, std::sync::atomic::Ordering::Release);
                    if oxide_core::LockExt::lock_recover(&queue.pending).is_empty()
                        || queue
                            .draining
                            .swap(true, std::sync::atomic::Ordering::AcqRel)
                    {
                        break;
                    }
                }
            })
            .detach();
    }
}

fn format_block_duration(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.2} s", (ms as f64) / 1000.0)
    } else {
        let mins = ms / 60_000;
        let secs = ((ms % 60_000) as f64) / 1000.0;
        format!("{mins}m {secs:.1}s")
    }
}

impl Render for TerminalSessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fullscreen = self.is_fullscreen_viewport();
        let view_entity = cx.entity();
        let palette = OxideTheme::read(cx).palette;
        let terminal_bg = palette.terminal_bg;
        let terminal_failed_bg = palette.terminal_failed_bg;
        let suggestion = self.inline_suggestion(cx);
        let mono_font = cx.theme().mono_font_family.clone();
        let term_font_size = f32::from(
            OxideTheme::read(cx)
                .appearance
                .font_style(crate::theme::FontRole::Terminal)
                .size,
        );
        let term_line_height = (term_font_size * (20.0 / 13.0)).round();
        let view_focus_click = view_entity.clone();
        let view_ctx_bg = view_entity.clone();
        if std::mem::take(&mut self.refocus_composer)
            && !fullscreen
            && self.focus_handle.is_focused(window)
        {
            self.focus_composer(window, cx);
        }
        if self.restore_focus_on_branch_close && !self.branch_popover_open {
            self.restore_focus_on_branch_close = false;
            self.focus_for_input(window, cx);
        }
        if self.branch_focus_filter_on_load && self.branch_popover_open && !self.branch_loading {
            self.branch_focus_filter_on_load = false;
            if self.branch_choices.len() > BRANCH_FILTER_FROM {
                self.branch_filter
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
            }
        }
        let composer_focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let line_strong = palette.element_border;
        let failed_text = mix_hsla(palette.text_bright, palette.error, 0.85);
        let blocks_closed = self.closed;

        v_flex()
            .id(("terminal-session", self.tab_id))
            .test_support()
            .key_context(TERMINAL_CONTEXT)
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let m = &event.keystroke.modifiers;
                let key = event.keystroke.key.as_str();
                if !this.branch_popover_open
                    && this.history_modal.is_none()
                    && this.has_input_focus(window, cx)
                    && m.shift
                    && !m.control
                    && !m.alt
                    && !m.platform
                    && matches!(key, "pageup" | "pagedown" | "home" | "end")
                {
                    let fullscreen = this.is_fullscreen_viewport();
                    if !fullscreen || !this.fullscreen_parser.screen().alternate_screen() {
                        this.handle_scroll_jump_key(key, fullscreen, window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            // The command line's own Tab binding (indent) and the window's (focus traversal)
            // would take Tab before the Terminal sees it.
            // A capture listener does not stop the action by itself: without stop_propagation the
            // Terminal's own Tab binding would run as well, and complete the line twice.
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                this.on_tab(false, window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                this.on_tab(true, window, cx);
                cx.stop_propagation();
            }))
            // With the menu open, Enter keeps the chosen candidate and Escape goes back to the
            // word as typed; neither runs the command.
            // The editor moves its caret with the arrows before the Terminal sees them; with the
            // menu open they move through the candidates instead.
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if let Some(menu) = this.completion.as_mut() {
                    menu.step(true);
                    this.show_completion(window, cx);
                    cx.stop_propagation();
                } else if !this.running
                    && !this.fullscreen_parser.screen().alternate_screen()
                    && !this.history.is_empty()
                    && (this.history_cursor.is_some()
                        || this.composer.read(cx).cursor_position().line == 0)
                {
                    this.step_history_up(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if let Some(menu) = this.completion.as_mut() {
                    menu.step(false);
                    this.show_completion(window, cx);
                    cx.stop_propagation();
                } else if !this.running
                    && !this.fullscreen_parser.screen().alternate_screen()
                    && this.history_cursor.is_some()
                {
                    this.step_history_down(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveRight, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if !this.running
                    && !this.fullscreen_parser.screen().alternate_screen()
                    && this.completion.is_none()
                {
                    let (value, pos) = {
                        let input = this.composer.read(cx);
                        (input.value().to_string(), input.cursor_position())
                    };
                    if !value.is_empty()
                        && !value.contains('\n')
                        && pos.line == 0
                        && pos.character as usize >= value.chars().count()
                        && let Some(suggestion) = this.inline_suggestion(cx)
                    {
                        this.composer.update(cx, |input, cx| {
                            set_command_line(input, suggestion, window, cx);
                        });
                        cx.stop_propagation();
                    }
                }
            }))
            .capture_action(cx.listener(|this, _: &InputEnter, _, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if this.completion.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                if this.history_modal.is_some() {
                    return;
                }
                if this.link_hint.take().is_some() {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if let Some(menu) = this.completion.as_mut() {
                    menu.unselect();
                    this.show_completion(window, cx);
                    this.completion = None;
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &SelectToStartOfLine, window, cx| {
                if !this.branch_popover_open
                    && this.history_modal.is_none()
                    && this.has_input_focus(window, cx)
                {
                    let fullscreen = this.is_fullscreen_viewport();
                    if !fullscreen || !this.fullscreen_parser.screen().alternate_screen() {
                        this.handle_scroll_jump_key("home", fullscreen, window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .capture_action(cx.listener(|this, _: &SelectToEndOfLine, window, cx| {
                if !this.branch_popover_open
                    && this.history_modal.is_none()
                    && this.has_input_focus(window, cx)
                {
                    let fullscreen = this.is_fullscreen_viewport();
                    if !fullscreen || !this.fullscreen_parser.screen().alternate_screen() {
                        this.handle_scroll_jump_key("end", fullscreen, window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &TerminalTab, window, cx| {
                this.on_tab(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TerminalTabPrev, window, cx| {
                this.on_tab(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchTerminalBranch, window, cx| {
                this.open_branch_popover(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &InputCopy, _, cx| {
                if this.copy_selection(cx) {
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &InputPaste, window, cx| {
                if this.paste_from_clipboard(window, cx, true) {
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|_, action: &InputEnter, _, cx| {
                if !action.shift {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                // Prevent `track_focus` on this container from re-focusing `self.focus_handle`
                // after `focus_composer` transfers focus to the command line.
                window.prevent_default();
                view_focus_click.update(cx, |this, cx| {
                    this.focus_for_input(window, cx);
                    cx.notify();
                });
            })
            .drag_over::<DraggedFilePath>(|style, _, _, cx| drop_target_style(style, cx))
            .drag_over::<ExternalPaths>(|style, _, _, cx| drop_target_style(style, cx))
            .drag_over::<DraggedGithubLink>(|style, _, _, cx| drop_target_style(style, cx))
            .on_drop(cx.listener(Self::on_drop_paths))
            .on_drop(cx.listener(Self::on_drop_sidebar_file))
            .on_drop(cx.listener(Self::on_drop_github_link))
            .size_full()
            .bg(terminal_bg)
            .when_some(self.error.as_ref(), |col, err| {
                col.child(
                    div()
                        .px_4()
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(err.clone()),
                )
            })
            .when_some(self.ssh_upload_error.as_ref(), |col, err| {
                col.child(
                    h_flex()
                        .id(("ssh-upload-error", self.tab_id))
                        .flex_none()
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .gap(px(8.))
                        .items_center()
                        .border_b_1()
                        .border_color(cx.theme().danger)
                        .bg(palette.surface)
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(13.))
                                .text_color(cx.theme().danger),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(err.clone()),
                        )
                        .child(
                            Button::new(("ssh-upload-error-dismiss", self.tab_id))
                                .outline()
                                .xsmall()
                                .h(px(20.))
                                .px(px(7.))
                                .label("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_ssh_upload_error(cx);
                                })),
                        ),
                )
            })
            .child(if fullscreen {
                let screen = self
                    .fullscreen_screen
                    .get_or_insert_with(|| {
                        Rc::new(RefCell::new(self.fullscreen_parser.screen().clone()))
                    })
                    .clone();
                let view_resize = view_entity.clone();
                let view_scroll = view_entity.clone();
                let view_mouse = view_entity.clone();
                let view_sel = view_entity.clone();
                let view_middle = view_entity.clone();
                let view_ctx_fs = view_entity.clone();
                let sel = self.fullscreen_selection;
                let anchor = self.drag_anchor.clone();
                let link_hint_anchor = self.link_hint_anchor.clone();
                let link_hover_state = self.link_hover_state.clone();
                let mouse_track = self.mouse_track.clone();
                let osc8_links = Rc::new(
                    self.fullscreen_parser
                        .callbacks()
                        .osc8
                        .snapshot(self.fullscreen_parser.screen()),
                );
                div()
                    .id(("terminal-alt-container", self.tab_id))
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .context_menu(move |menu, _, _| {
                        let v_copy = view_ctx_fs.clone();
                        let v_paste = view_ctx_fs.clone();
                        let v_bottom = view_ctx_fs.clone();
                        let v_clear = view_ctx_fs.clone();
                        menu.item(context_menu_item(
                            "ctx-term-fs-copy",
                            "Copy",
                            None,
                            false,
                            move |_, _, cx| {
                                v_copy.update(cx, |this, cx| {
                                    let _ = this.copy_selection(cx);
                                });
                            },
                        ))
                        .item(context_menu_item(
                            "ctx-term-fs-paste",
                            "Paste",
                            None,
                            false,
                            move |_, window, cx| {
                                v_paste.update(cx, |this, cx| {
                                    let _ = this.paste_from_clipboard(window, cx, false);
                                });
                            },
                        ))
                        .separator()
                        .item(context_menu_item(
                            "ctx-term-fs-bottom",
                            "Jump to bottom",
                            None,
                            false,
                            move |_, _, cx| {
                                v_bottom.update(cx, |this, cx| {
                                    this.cancel_scroll_animations();
                                    this.snap_fullscreen_to_bottom(cx);
                                });
                            },
                        ))
                        .item(context_menu_item(
                            "ctx-term-fs-clear",
                            "Clear scrollback",
                            None,
                            false,
                            move |_, _, cx| {
                                v_clear.update(cx, |this, cx| {
                                    this.clear_fullscreen_scrollback(cx);
                                });
                            },
                        ))
                    })
                    .child(
                        TerminalGridElement::new(("terminal-alt-grid", self.tab_id), screen)
                            .fill_height(true)
                            .scroll_offset_px(self.fullscreen_scroll_offset_px)
                            .show_cursor(true)
                            .selection(sel)
                            .drag_anchor(anchor)
                            .drag_mouse_pos(self.drag_mouse_pos.clone())
                            .drag_down_pos(self.drag_down_pos.clone())
                            .drag_geometry(self.drag_geometry.clone())
                            .on_drag_autoscroll({
                                let view_auto = view_entity.clone();
                                move |window, cx| {
                                    view_auto.update(cx, |this, cx| {
                                        this.maybe_schedule_drag_autoscroll(window, cx);
                                    });
                                }
                            })
                            .link_hint_anchor(link_hint_anchor)
                            .link_hover_state(link_hover_state)
                            .mouse_track(mouse_track)
                            .osc8_links(osc8_links)
                            .on_resize(move |rows, cols, cx| {
                                view_resize.update(cx, |this, cx| this.resize_pty(rows, cols, cx));
                            })
                            .on_scroll(move |scroll, cx| {
                                view_scroll.update(cx, |this, cx| {
                                    this.scroll_fullscreen(scroll, cx);
                                });
                            })
                            .on_mouse(move |kind, row, col, mods, window, cx| {
                                view_mouse.update(cx, |this, cx| {
                                    this.handle_mouse_event(kind, row, col, mods, window, cx);
                                });
                            })
                            .on_middle_click(move |window, cx| {
                                view_middle.update(cx, |this, cx| {
                                    let _ = this.paste_from_clipboard(window, cx, false);
                                });
                            })
                            .on_selection(move |next_sel, cx| {
                                view_sel.update(cx, |this, cx| {
                                    this.fullscreen_selection = next_sel;
                                    cx.notify();
                                });
                            })
                            .on_open_url({
                                let view_open = view_entity.clone();
                                move |url, _, cx| {
                                    view_open.update(cx, |this, cx| {
                                        if this.link_hint.take().is_some() {
                                            cx.notify();
                                        }
                                    });
                                    diag::best_effort(
                                        "open terminal link",
                                        CoreGlobal::read(cx).core.open_terminal_link(&url),
                                    );
                                }
                            })
                            .on_hint_link({
                                let view_hint = view_entity.clone();
                                move |target, pos, _, cx| {
                                    view_hint.update(cx, |this, cx| {
                                        this.handle_link_hint(target, pos, cx);
                                    });
                                }
                            })
                            .on_link_hover({
                                let view_hover = view_entity.clone();
                                move |_, _, cx| {
                                    view_hover.update(cx, |_, cx| {
                                        cx.notify();
                                    });
                                }
                            })
                            .when_some(
                                (self.ssh_session.is_none())
                                    .then(|| self.on_open_file.clone())
                                    .flatten(),
                                |grid, on_open_file| {
                                    let view_open = view_entity.clone();
                                    grid.on_open_file(move |raw, window, cx| {
                                        let resolved = view_open.update(cx, |this, cx| {
                                            if this.link_hint.take().is_some() {
                                                cx.notify();
                                            }
                                            this.resolve_local_path_candidate(&raw)
                                        });
                                        if let Some(path) = resolved {
                                            on_open_file(path, window, cx);
                                        }
                                    })
                                },
                            ),
                    )
                    .into_any_element()
            } else {
                let blocks_closed_flag = self.closed;
                for block in &mut self.blocks {
                    if !block.ended && block.screen_cache.is_none() {
                        if block.metrics_dirty {
                            let is_running = block.started && !blocks_closed_flag;
                            let guard = oxide_core::LockExt::lock_recover(&*block.parser);
                            let screen = guard.screen();
                            block.has_visible_output = has_visible_content(screen);
                            let start_row = first_content_row(screen, is_running);
                            let end_row = total_content_rows(screen, is_running);
                            block.start_row = start_row;
                            block.content_rows = end_row.saturating_sub(start_row).max(1);
                            block.metrics_dirty = false;
                        }
                    } else if block.screen_cache.is_none() {
                        let is_running = block.started && !block.ended && !blocks_closed_flag;
                        let screen = {
                            let guard = oxide_core::LockExt::lock_recover(&*block.parser);
                            guard.screen().clone()
                        };
                        block.has_visible_output = has_visible_content(&screen);
                        let start_row = first_content_row(&screen, is_running);
                        let end_row = total_content_rows(&screen, is_running);
                        block.start_row = start_row;
                        block.content_rows = end_row.saturating_sub(start_row).max(1);
                        block.screen_cache = Some(Rc::new(RefCell::new(screen)));
                        block.metrics_dirty = false;
                    }
                }
                // The PTY is as big as the block list's text area (inside the output's margins), so
                // what a program prints wraps where the block shows it.
                let view_measure = view_entity.clone();
                let measure = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(34.))
                    .right(px(20.))
                    .child(
                        TerminalGridElement::new(
                            ("terminal-measure", self.tab_id),
                            self.pty_screen.clone(),
                        )
                        .fill_height(true)
                        .measure_only(true)
                        .on_resize(move |rows, cols, cx| {
                            view_measure.update(cx, |this, cx| this.resize_pty(rows, cols, cx));
                        }),
                    );

                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(measure)
                    .child(
                        v_flex()
                            .id(("terminal-block-scroll", self.tab_id))
                            .size_full()
                            // GPUI's own scrolling on this element, so `scroll_handle` moves it:
                            // gpui-component's scrollbar wrapper scrolls an inner area with a handle
                            // of its own. It also stops at its ends, like the Tauri view, without the
                            // macOS bounce.
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, _| {
                                this.inline_scroll_ease.cancel();
                                let line_h = terminal_cell_line_height(term_font_size);
                                let delta_y = f32::from(event.delta.pixel_delta(px(line_h)).y);
                                if delta_y > 0.0 {
                                    this.follow_output = false;
                                } else if delta_y < 0.0 {
                                    let max_y =
                                        f32::from(this.scroll_handle.max_offset().y).max(0.0);
                                    let projected_y =
                                        f32::from(this.scroll_handle.offset().y) + delta_y;
                                    if projected_y <= -max_y + 4.0 {
                                        this.follow_output = true;
                                    }
                                }
                            }))
                            .pt(px(4.))
                            .context_menu(move |menu, _, _| {
                                let v_copy = view_ctx_bg.clone();
                                let v_paste = view_ctx_bg.clone();
                                let v_clear = view_ctx_bg.clone();
                                menu.item(context_menu_item(
                                    "ctx-term-bg-copy",
                                    "Copy",
                                    None,
                                    false,
                                    move |_, _, cx| {
                                        v_copy.update(cx, |this, cx| {
                                            let _ = this.copy_selection(cx);
                                        });
                                    },
                                ))
                                .item(context_menu_item(
                                    "ctx-term-bg-paste",
                                    "Paste",
                                    None,
                                    false,
                                    move |_, window, cx| {
                                        v_paste.update(cx, |this, cx| {
                                            let _ = this.paste_from_clipboard(window, cx, true);
                                        });
                                    },
                                ))
                                .separator()
                                .item(context_menu_item(
                                    "ctx-term-bg-clear",
                                    "Clear terminal",
                                    None,
                                    false,
                                    move |_, _, cx| {
                                        v_clear.update(cx, |this, cx| {
                                            this.blocks.clear();
                                            this.persist_terminal_state(cx);
                                            cx.notify();
                                        });
                                    },
                                ))
                            })
                            .occlude(true)
                            .child(div().flex_1())
                            .children(self.blocks.iter().enumerate().map(|(ix, block)| {
                                let is_running = block.started && !block.ended && !blocks_closed;
                                let finished = block.ended || (blocks_closed && block.started);
                                // Ended without a zero exit status, or the shell went away before it reported one.
                                // Leaving an agent CLI (Claude Code, Codex, …) or anything else with Ctrl+C is
                                // how one ends it, not a failure. If an agent command failed without ever
                                // entering the alternate screen (e.g. command not found), show the error.
                                const WINDOWS_CTRL_C_EXIT: i32 = -1073741510; // 0xC000013A
                                let ctrl_c_exit = matches!(
                                    block.exit_code,
                                    Some(130) | Some(WINDOWS_CTRL_C_EXIT)
                                );
                                let agent_ran = block.agent.is_some()
                                    && (block.exit_code == Some(0)
                                        || ctrl_c_exit
                                        || block.used_alt_screen);
                                let quiet_exit = ctrl_c_exit || agent_ran;
                                // A finished agent session that left no main-screen output shows
                                // one line; if it printed output (e.g. a resume command), keep it visible.
                                let ended_agent = ended_agent_banner(
                                    block.agent,
                                    finished,
                                    agent_ran,
                                    block.has_visible_output,
                                );
                                let failed = finished && block.exit_code != Some(0) && !quiet_exit;
                                let grid_screen: super::grid_element::TerminalScreenSource =
                                    if let Some(screen) = block.screen_cache.clone() {
                                        screen.into()
                                    } else {
                                        Arc::clone(&block.parser).into()
                                    };
                                let rail_color = if failed {
                                    palette.error
                                } else if is_running {
                                    palette.text_accent
                                } else {
                                    cx.theme().transparent
                                };
                                let status_text = if !finished {
                                    String::new()
                                } else {
                                    let end = if block.completed_at_ms > 0 {
                                        block.completed_at_ms
                                    } else {
                                        block.at_ms
                                    };
                                    let dur = format_block_duration((end - block.at_ms).max(0));
                                    match block.exit_code {
                                        Some(0) => dur,
                                        Some(_) if quiet_exit => dur,
                                        Some(code) => format!("exit {code} · {dur}"),
                                        None => format!("shell exited · {dur}"),
                                    }
                                };
                                let prompt_color = if failed {
                                    failed_text
                                } else if is_running {
                                    palette.text_accent
                                } else {
                                    mix_hsla(palette.text_disabled, palette.text_accent, 0.55)
                                };
                                let status_color = if failed {
                                    failed_text
                                } else {
                                    palette.text_disabled
                                };
                                // Where the last session's blocks end and the new shell begins.
                                let show_restored_divider = block.restored
                                    && !self.blocks.get(ix + 1).is_some_and(|next| next.restored);
                                let after_divider =
                                    ix > 0 && self.blocks[ix - 1].restored && !block.restored;
                                let top_border = ix > 0 && !after_divider;
                                let view_sel = view_entity.clone();
                                let view_ctx = view_entity.clone();
                                let block_cmd = block.command.clone();
                                let block_token = block.token.clone();
                                let has_output = block.has_visible_output;
                                let anchor = block.drag_anchor.clone();
                                let link_hint_anchor = block.link_hint_anchor.clone();
                                let link_hover_state = block.link_hover_state.clone();

                                v_flex()
                                    .w_full()
                                    .child(
                                        v_flex()
                                            .id(("terminal-block", ix))
                                            .group("terminal-block")
                                            .relative()
                                            .w_full()
                                            .when(top_border, |el| {
                                                el.border_t_1().border_color(palette.border)
                                            })
                                            .when(failed, |el| el.bg(terminal_failed_bg))
                                            .child(
                                                div()
                                                    .absolute()
                                                    .top_0()
                                                    .bottom_0()
                                                    .left_0()
                                                    .w(px(2.))
                                                    .bg(rail_color)
                                                    .when(!failed && !is_running, |d| {
                                                        d.group_hover("terminal-block", |s| {
                                                            s.bg(line_strong)
                                                        })
                                                    }),
                                            )
                                            .context_menu(move |menu, _, _| {
                                                let v_copy = view_ctx.clone();
                                                let v_copy_out = view_ctx.clone();
                                                let v_clear = view_ctx.clone();
                                                let cmd_copy = block_cmd.clone();
                                                let token_copy = block_token.clone();
                                                let token_out = block_token.clone();
                                                menu.item(context_menu_item(
                                                    ("ctx-blk-copy", ix),
                                                    "Copy",
                                                    None,
                                                    false,
                                                    move |_, _, cx| {
                                                        v_copy.update(cx, |this, cx| {
                                                            if !this.copy_selection(cx) {
                                                                this.copy_block(&token_copy, cx);
                                                            }
                                                        });
                                                    },
                                                ))
                                                .item(context_menu_item(
                                                    ("ctx-blk-copy-cmd", ix),
                                                    "Copy command",
                                                    None,
                                                    cmd_copy.is_empty(),
                                                    move |_, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                cmd_copy.clone(),
                                                            ),
                                                        );
                                                    },
                                                ))
                                                .item(context_menu_item(
                                                    ("ctx-blk-copy-output", ix),
                                                    "Copy output",
                                                    None,
                                                    !has_output,
                                                    move |_, _, cx| {
                                                        v_copy_out.update(cx, |this, cx| {
                                                            this.copy_block_output(&token_out, cx);
                                                        });
                                                    },
                                                ))
                                                .separator()
                                                .item(context_menu_item(
                                                    ("ctx-blk-clear", ix),
                                                    "Clear terminal",
                                                    None,
                                                    false,
                                                    move |_, _, cx| {
                                                        v_clear.update(cx, |this, cx| {
                                                            this.blocks.clear();
                                                            this.persist_terminal_state(cx);
                                                            cx.notify();
                                                        });
                                                    },
                                                ))
                                            })
                                            .occlude(true)
                                            .child(
                                                // The $ hangs in the gutter, so the command keeps its output's text edge.
                                                h_flex()
                                                    .items_baseline()
                                                    .gap(px(8.))
                                                    .pl(px(14.))
                                                    .pr(px(20.))
                                                    .py(px(8.))
                                                    .font_family(mono_font.clone())
                                                    .text_size(px(term_font_size))
                                                    .child(
                                                        div()
                                                            .flex_none()
                                                            .w(px(8.))
                                                            .mr(px(4.))
                                                            .text_color(prompt_color)
                                                            .child("$"),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .font_semibold()
                                                            .text_color(palette.text_bright)
                                                            .child(block.command.clone()),
                                                    )
                                                    .when(!status_text.is_empty(), |row| {
                                                        row.child(
                                                            div()
                                                                .flex_none()
                                                                .text_size(px(11.))
                                                                .text_color(status_color)
                                                                .child(status_text),
                                                        )
                                                    }),
                                            )
                                            .when_some(ended_agent, |el, agent| {
                                                el.child(
                                                    h_flex()
                                                        .ml(px(34.))
                                                        .mr(px(20.))
                                                        .pb(px(8.))
                                                        .gap(px(6.))
                                                        .items_center()
                                                        .text_size(px(12.))
                                                        .text_color(palette.text_muted)
                                                        .child(
                                                            img(agent.asset_path)
                                                                .size(px(12.))
                                                                .flex_none(),
                                                        )
                                                        .child(format!(
                                                            "{} session ended",
                                                            agent.name
                                                        )),
                                                )
                                            })
                                            .when_some(
                                                block
                                                    .ssh_ended_target
                                                    .as_ref()
                                                    .filter(|_| {
                                                        finished && !block.has_visible_output
                                                    })
                                                    .cloned(),
                                                |el, target| {
                                                    el.child(
                                                        h_flex()
                                                            .ml(px(34.))
                                                            .mr(px(20.))
                                                            .pb(px(8.))
                                                            .gap(px(6.))
                                                            .items_center()
                                                            .text_size(px(12.))
                                                            .text_color(palette.text_muted)
                                                            .child(
                                                                Icon::new(LucideIcon::Terminal)
                                                                    .size(px(12.))
                                                                    .text_color(palette.text_muted),
                                                            )
                                                            .child(format!(
                                                                "SSH session ended · {target}"
                                                            )),
                                                    )
                                                },
                                            )
                                            .when(
                                                block.has_visible_output,
                                                |el| {
                                                    let mouse_active = is_running
                                                        && self.active_mouse_protocol().0
                                                            != vt100::MouseProtocolMode::None;
                                                    let mut grid = TerminalGridElement::new(
                                                        ("block-grid", ix),
                                                        grid_screen,
                                                    )
                                                    .start_row(block.start_row)
                                                    .content_rows(block.content_rows)
                                                    .soften_default_fg(!is_running)
                                                    .show_cursor(is_running)
                                                    .failed(failed)
                                                    .selection(block.selection)
                                                    .drag_anchor(anchor)
                                                    .drag_mouse_pos(self.drag_mouse_pos.clone())
                                                    .drag_down_pos(self.drag_down_pos.clone())
                                                    .drag_geometry(self.drag_geometry.clone())
                                                    .on_drag_autoscroll({
                                                        let view_auto = view_entity.clone();
                                                        move |window, cx| {
                                                            view_auto.update(cx, |this, cx| {
                                                                this.maybe_schedule_drag_autoscroll(
                                                                    window, cx,
                                                                );
                                                            });
                                                        }
                                                    })
                                                    .link_hint_anchor(link_hint_anchor)
                                                    .link_hover_state(link_hover_state)
                                                    .line_cache(Rc::clone(&block.line_cache))
                                                    .on_selection(move |next_sel, cx| {
                                                        view_sel.update(cx, |this, cx| {
                                                            if let Some(b) = this.blocks.get_mut(ix)
                                                            {
                                                                b.selection = next_sel;
                                                                cx.notify();
                                                            }
                                                        });
                                                    })
                                                    .on_open_url({
                                                        let view_open = view_entity.clone();
                                                        move |url, _, cx| {
                                                            view_open.update(cx, |this, cx| {
                                                                if this.link_hint.take().is_some() {
                                                                    cx.notify();
                                                                }
                                                            });
                                                            diag::best_effort(
                                                                "open terminal link",
                                                                CoreGlobal::read(cx)
                                                                    .core
                                                                    .open_terminal_link(&url),
                                                            );
                                                        }
                                                    })
                                                    .on_hint_link({
                                                        let view_hint = view_entity.clone();
                                                        move |target, pos, _, cx| {
                                                            view_hint.update(cx, |this, cx| {
                                                                this.handle_link_hint(
                                                                    target, pos, cx,
                                                                );
                                                            });
                                                        }
                                                    })
                                                    .on_link_hover({
                                                        let view_hover = view_entity.clone();
                                                        move |_, _, cx| {
                                                            view_hover.update(cx, |_, cx| {
                                                                cx.notify();
                                                            });
                                                        }
                                                    })
                                                    .osc8_links(Rc::new({
                                                        let guard =
                                                            oxide_core::LockExt::lock_recover(
                                                                &*block.parser,
                                                            );
                                                        guard
                                                            .callbacks()
                                                            .osc8
                                                            .snapshot(guard.screen())
                                                    }))
                                                    .when_some(
                                                        self.on_open_file.clone(),
                                                        |grid, on_open_file| {
                                                            let view_open = view_entity.clone();
                                                            grid.on_open_file(
                                                                move |raw, window, cx| {
                                                                    let resolved = view_open
                                                                        .update(cx, |this, cx| {
                                                                            if this.link_hint.take().is_some() {
                                                                                cx.notify();
                                                                            }
                                                                            this.resolve_local_path_candidate(&raw)
                                                                        });
                                                                    if let Some(path) = resolved {
                                                                        on_open_file(
                                                                            path, window, cx,
                                                                        );
                                                                    }
                                                                },
                                                            )
                                                        },
                                                    );
                                                    if is_running {
                                                        let view_mouse = view_entity.clone();
                                                        grid = grid
                                                            .mouse_track(self.mouse_track.clone())
                                                            .on_mouse(
                                                                move |kind, row, col, mods, window, cx| {
                                                                    view_mouse.update(cx, |this, cx| {
                                                                        this.handle_mouse_event(
                                                                            kind, row, col, mods,
                                                                            window, cx,
                                                                        );
                                                                    });
                                                                },
                                                            );
                                                    }
                                                    if mouse_active {
                                                        let view_scroll = view_entity.clone();
                                                        grid = grid.on_scroll(move |scroll, cx| {
                                                            view_scroll.update(cx, |this, cx| {
                                                                this.scroll_fullscreen(scroll, cx);
                                                            });
                                                        });
                                                    }
                                                    el.child(
                                                        div()
                                                            .pl(px(34.))
                                                            .pr(px(20.))
                                                            .pb(px(8.))
                                                            .child(grid),
                                                    )
                                                },
                                            ),
                                    )
                                    .when(show_restored_divider, |col| {
                                        col.child(
                                            h_flex()
                                                .px(px(20.))
                                                .py(px(10.))
                                                .gap(px(10.))
                                                .items_center()
                                                .text_size(px(11.))
                                                .text_color(palette.text_disabled)
                                                .child(div().flex_1().h(px(1.)).bg(palette.border))
                                                .child("Restored session")
                                                .child(div().flex_1().h(px(1.)).bg(palette.border)),
                                        )
                                    })
                            })),
                    )
                    .child(gpui_kit::component::scroll::Scrollbar::vertical(
                        &self.scroll_handle,
                    ))
                    .into_any_element()
            })
            .when(self.closed, |col| {
                col.child(
                    h_flex()
                        .flex_none()
                        .min_h(px(crate::workspace::WORKSPACE_FOOTER_HEIGHT))
                        .px(px(20.))
                        .py(px(10.))
                        .gap(px(12.))
                        .items_center()
                        .border_t_1()
                        .border_color(palette.border)
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child("Shell exited.")
                        .child(
                            Button::new(("restart-shell", self.tab_id))
                                .small()
                                .outline()
                                .label("Start a new shell")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_shell(cx);
                                })),
                        ),
                )
            })
            // The command line is the next prompt of the Terminal itself: no card or fill, and its $
            // lines up with the $ of the Command blocks above.
            .when(!self.closed && !fullscreen && !self.show_running, |col| {
                let current = self.composer.read(cx).value().to_string();
                let ghost = suggestion
                    .as_deref()
                    .and_then(|s| {
                        s.strip_prefix(current.as_str())
                            .or_else(|| s.get(current.len()..))
                    })
                    .filter(|rest| !rest.is_empty())
                    .map(str::to_string);
                let menu_rows: Vec<AnyElement> = if let Some(menu) = &self.completion {
                    menu.items
                        .iter()
                        .enumerate()
                        .map(|(ix, item)| {
                            menu_option(
                                ("completion-item", ix),
                                menu.selected == Some(ix),
                                &palette,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(menu) = this.completion.as_mut() {
                                    menu.select(ix);
                                }
                                this.show_completion(window, cx);
                                this.completion = None;
                                this.focus_composer(window, cx);
                            }))
                            .when(menu.selected == Some(ix), |row| {
                                row.debug_selector(|| "completion-selected".into())
                            })
                            .child(div().flex_1().min_w_0().truncate().child(item.clone()))
                            .into_any_element()
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let cursor_col = self.composer.read(cx).cursor_position().character;
                let pane_width = 54.0 + f32::from(self.pty_cols) * (term_font_size * 0.6);
                let (history_left, history_width) =
                    history_popup_layout(pane_width, cursor_col, term_font_size * 0.6);
                col.child(
                    v_flex()
                        .relative()
                        .w_full()
                        .min_h(px(crate::workspace::WORKSPACE_FOOTER_HEIGHT))
                        .flex_none()
                        .pl(px(14.))
                        .pr(px(20.))
                        .py(px(6.))
                        .gap(px(6.))
                        .border_t_1()
                        .border_color(palette.border)
                        .child(self.render_prompt_context(cx))
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(8.))
                                .items_start()
                                .font_family(mono_font.clone())
                                .text_size(px(term_font_size))
                                .line_height(px(term_line_height))
                                .child(
                                    div()
                                        .flex_none()
                                        .w(px(8.))
                                        .mr(px(4.))
                                        .py(px(4.))
                                        .text_color(if composer_focused {
                                            palette.text_accent
                                        } else {
                                            palette.text_disabled
                                        })
                                        .child("$"),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_w_0()
                                        .py(px(2.))
                                        // The rest of the suggested command, after what is typed.
                                        .when_some(ghost, |editor, rest| {
                                            editor.child(
                                                h_flex()
                                                    .absolute()
                                                    .top(px(4.))
                                                    .left_0()
                                                    .right_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .child(
                                                        div()
                                                            .flex_none()
                                                            .text_color(cx.theme().transparent)
                                                            .child(current.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_none()
                                                            .text_color(palette.text_disabled)
                                                            .child(rest),
                                                    ),
                                            )
                                        })
                                        .child(
                                            // The editor's own padding moves into the gutter, so its
                                            // text starts on the output's text edge.
                                            div().ml(px(-8.)).child(
                                                Textarea::new(&self.composer)
                                                    .appearance(false)
                                                    .bordered(false)
                                                    .small()
                                                    .font_family(mono_font.clone())
                                                    .text_size(px(term_font_size))
                                                    .line_height(px(term_line_height)),
                                            ),
                                        ),
                                ),
                        )
                        .when(!menu_rows.is_empty(), |composer| {
                            composer.child(
                                v_flex()
                                    .id(("terminal-completion-popover", self.tab_id))
                                    .debug_selector(|| "completion-menu".into())
                                    .absolute()
                                    .bottom_full()
                                    .left(px(24.))
                                    .min_w(px(220.))
                                    .max_w(px(360.))
                                    .p(px(3.))
                                    .bg(palette.surface)
                                    .border_1()
                                    .border_color(palette.border)
                                    .rounded(px(6.))
                                    .shadow_lg()
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                        if this.completion.take().is_some() {
                                            cx.notify();
                                        }
                                    }))
                                    .font_family(mono_font.clone())
                                    .text_size(px(term_font_size))
                                    .child(
                                        // Scrolls by wheel and follows Tab and the arrows,
                                        // without a scrollbar.
                                        v_flex()
                                            .id(("terminal-completion-list", self.tab_id))
                                            .max_h(px(264.))
                                            .overflow_y_scroll()
                                            .lock_scroll_axis()
                                            .track_scroll(&self.completion_scroll)
                                            // The wheel scrolls the menu, not the output behind it.
                                            .on_scroll(|_, _, cx| cx.stop_propagation())
                                            .children(menu_rows),
                                    ),
                            )
                        })
                        .when_some(self.history_modal.clone(), |composer, modal| {
                            composer.child(
                                div()
                                    .id(("terminal-history-popover", self.tab_id))
                                    .test_support()
                                    .absolute()
                                    .bottom_full()
                                    .mb(px(6.))
                                    .left(px(history_left))
                                    .w(px(history_width))
                                    .bg(cx.theme().popover)
                                    .border_1()
                                    .border_color(palette.border)
                                    .rounded(cx.theme().radius_lg)
                                    .shadow_lg()
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                                        this.close_history_modal(window, cx);
                                    }))
                                    .child(modal),
                            )
                        }),
                )
            })
            .when_some(self.link_hint.clone(), |col, hint| {
                col.child(self.render_link_hint_popover(hint, window, cx))
            })
    }
}

impl TerminalSessionView {
    fn handle_link_hint(
        &mut self,
        target: TerminalLinkTarget,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (display, resolved_path) = match &target {
            TerminalLinkTarget::Url(url) => (url.clone(), None),
            TerminalLinkTarget::File(raw) => {
                let Some(path) = self.resolve_local_path_candidate(raw) else {
                    return;
                };
                (path.display().to_string(), Some(path))
            }
        };
        self.link_hint = Some(TerminalLinkHint {
            target,
            display,
            resolved_path,
            position,
        });
        cx.notify();
    }

    fn take_link_hint_for_open(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(TerminalLinkHint, Option<OpenLocalFileCallback>)> {
        let hint = self.link_hint.take()?;
        let on_open_file = self.on_open_file.clone();
        cx.notify();
        Some((hint, on_open_file))
    }

    fn open_link_hint_action(view: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let taken = view.update(cx, |this, cx| this.take_link_hint_for_open(cx));
        let Some((hint, on_open_file)) = taken else {
            return;
        };
        match hint.target {
            TerminalLinkTarget::Url(url) => {
                diag::best_effort(
                    "open terminal link",
                    CoreGlobal::read(cx).core.open_terminal_link(&url),
                );
            }
            TerminalLinkTarget::File(_) => {
                if let (Some(cb), Some(path)) = (on_open_file, hint.resolved_path) {
                    cb(path, window, cx);
                }
            }
        }
    }

    fn render_link_hint_popover(
        &self,
        hint: TerminalLinkHint,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        const MAX_WIDTH: f32 = 340.0;
        const MARGIN: f32 = 12.0;
        const OFFSET_Y: f32 = 14.0;

        let viewport = window.viewport_size();
        let x = f32::from(hint.position.x)
            .clamp(MARGIN, (f32::from(viewport.width) - MARGIN).max(MARGIN));
        let click_y = f32::from(hint.position.y);
        let place_above = click_y > 90.0;
        let anchor = if place_above {
            Anchor::BottomLeft
        } else {
            Anchor::TopLeft
        };
        let y = if place_above {
            click_y - OFFSET_Y
        } else {
            click_y + OFFSET_Y
        };
        let modifier_label = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        };

        deferred(
            anchored()
                .position(point(px(x), px(y)))
                .anchor(anchor)
                .snap_to_window_with_margin(px(MARGIN))
                .child(
                    v_flex()
                        .id(("terminal-link-hint-popover", self.tab_id))
                        .test_support()
                        .occlude()
                        .min_w(px(210.))
                        .max_w(px(MAX_WIDTH))
                        .px(px(10.))
                        .py(px(8.))
                        .gap(px(6.))
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius_lg)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if this.link_hint.take().is_some() {
                                cx.notify();
                            }
                        }))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(
                                    Icon::new(IconName::ExternalLink)
                                        .size(px(12.))
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(cx.theme().popover_foreground)
                                        .child(hint.display),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(Kbd::label(modifier_label))
                                        .child("Click to open"),
                                )
                                .child({
                                    let view_open = cx.entity();
                                    Button::new(("terminal-link-hint-open", self.tab_id))
                                        .outline()
                                        .xsmall()
                                        .h(px(20.))
                                        .px(px(8.))
                                        .label("Open")
                                        .on_click(move |_, window, cx| {
                                            Self::open_link_hint_action(&view_open, window, cx);
                                        })
                                }),
                        ),
                ),
        )
        .into_any_element()
    }
}

fn strip_windows_verbatim_prefix(raw: &str) -> std::borrow::Cow<'_, str> {
    if !cfg!(windows) {
        return std::borrow::Cow::Borrowed(raw);
    }
    if let Some(unc) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix("//?/UNC/"))
    {
        return std::borrow::Cow::Owned(format!(r"\\{unc}"));
    }
    if let Some(local) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        return std::borrow::Cow::Borrowed(local);
    }
    std::borrow::Cow::Borrowed(raw)
}

fn history_popup_layout(pane_width: f32, cursor_col: u32, char_width: f32) -> (f32, f32) {
    const TEXT_ORIGIN_X: f32 = 34.0;
    const EDGE_MARGIN: f32 = 14.0;
    const PREFERRED_WIDTH: f32 = 520.0;
    const MIN_WIDTH: f32 = 260.0;

    let max_available = (pane_width - EDGE_MARGIN * 2.0).max(MIN_WIDTH);
    let width = PREFERRED_WIDTH.min(max_available);
    let cursor_x = TEXT_ORIGIN_X + (cursor_col as f32) * char_width;
    let max_left = (pane_width - width - EDGE_MARGIN).max(EDGE_MARGIN);
    let left = cursor_x.clamp(EDGE_MARGIN, max_left);
    (left, width)
}

/// The border that shows the Terminal takes what is being dragged over it.
fn drop_target_style(style: StyleRefinement, cx: &App) -> StyleRefinement {
    style.border_2().border_color(cx.theme().primary)
}

fn format_dropped_paths_text(paths: &[PathBuf], windows: bool) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let quoted: Vec<String> = paths.iter().map(|p| quote_shell_path(p, windows)).collect();
    Some(format!("{} ", quoted.join(" ")))
}

fn merge_composer_dropped_text(current: &str, dropped_text: &str) -> String {
    if current.is_empty() || current.ends_with([' ', '\n', '\t']) {
        format!("{current}{dropped_text}")
    } else {
        format!("{current} {dropped_text}")
    }
}

/// Encodes text for PTY input, normalizing line endings (`\r\n` / `\n` -> `\r`), wrapping
/// with bracketed paste markers when `bracketed` is true, and stripping `ESC` (`0x1b`) and C1
/// control characters (`U+0080..=U+009F`) so pasted text cannot break out of bracketed mode.
fn encode_pty_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut normalized = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            normalized.push('\r');
        } else if ch == '\n' {
            normalized.push('\r');
        } else {
            normalized.push(ch);
        }
    }
    if !bracketed {
        return normalized.into_bytes();
    }
    let mut buf = Vec::with_capacity(normalized.len() + 12);
    buf.extend_from_slice(b"\x1b[200~");
    for ch in normalized.chars() {
        if ch != '\x1b' && !('\u{0080}'..='\u{009f}').contains(&ch) {
            let mut utf8 = [0u8; 4];
            buf.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
        }
    }
    buf.extend_from_slice(b"\x1b[201~");
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::github_link_drag::GithubLinkDragExt as _;

    /// A view whose sidebar callback records the last running program it was told about.
    fn view_reporting_running(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (
        Entity<TerminalSessionView>,
        &mut gpui_kit::VisualTestContext,
        Arc<std::sync::Mutex<Option<RunningProgram>>>,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
        let seen = Arc::new(std::sync::Mutex::new(None));
        let record = Arc::clone(&seen);
        let (view, window) = cx.add_window_view(move |window, cx| {
            TerminalSessionView::new(
                104,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(move |running, _| *record.lock_recover() = running),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });
        (view, window, seen)
    }

    fn start_block(
        v: &mut TerminalSessionView,
        command: &str,
        cx: &mut Context<TerminalSessionView>,
    ) {
        let token = format!("blk-{command}");
        let mut block = CommandBlock::new(token.clone(), command.into(), 24, 80);
        block.started = true;
        v.blocks.push(block);
        v.active_token = Some(token);
        v.set_running(true, command.into(), cx);
    }

    /// Every status the view emits, in order.
    fn recorded_statuses(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
    ) -> Arc<std::sync::Mutex<Vec<Option<TerminalStatus>>>> {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        window.update(|_, cx| {
            cx.subscribe(view, move |_, event: &TerminalStatusChanged, _| {
                record.lock_recover().push(event.0);
            })
            .detach();
        });
        seen
    }

    fn feed(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
        bytes: &str,
    ) {
        view.update(window, |v, cx| v.process_pty_bytes(bytes.as_bytes(), cx));
        window.run_until_parked();
    }

    fn report(state: &str) -> String {
        format!("\x1b]7501;state={state}:app=claude-code\x1b\\")
    }

    fn start_and_wait(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
        command: &str,
    ) {
        view.update(window, |v, cx| start_block(v, command, cx));
        window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
        window.run_until_parked();
    }

    fn end_block(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
        command: &str,
        exit_code: i32,
    ) {
        feed(
            view,
            window,
            &format!("\x1b]633;Oxide;blk-{command};end;{exit_code};\x07"),
        );
    }

    #[gpui_kit::test]
    async fn an_idle_agent_has_no_status_until_it_starts_working(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_statuses(&view, window);
        start_and_wait(&view, window, "claude");
        feed(&view, window, &report("idle"));
        assert!(seen.lock_recover().is_empty());

        feed(&view, window, &report("working"));
        feed(&view, window, &report("done"));
        feed(&view, window, &report("idle"));
        feed(&view, window, &report("working"));
        feed(&view, window, &report("error"));
        assert_eq!(
            *seen.lock_recover(),
            [
                Some(TerminalStatus::Working),
                Some(TerminalStatus::Done),
                Some(TerminalStatus::Working),
                Some(TerminalStatus::Failed),
            ]
        );
    }

    /// OpenCode never says `done`: it withdraws the session's record and goes back to `idle`.
    #[gpui_kit::test]
    async fn a_turn_that_ends_in_idle_is_done(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_statuses(&view, window);
        start_and_wait(&view, window, "opencode");
        feed(&view, window, "\x1b]7501;state=idle:app=opencode\x07");
        feed(&view, window, "\x1b]7501;state=working:app=opencode\x07");
        feed(
            &view,
            window,
            "\x1b]7501;state=working:id=ses_1:app=opencode\x07",
        );
        feed(&view, window, "\x1b]7501;state=clear:id=ses_1\x07");
        feed(&view, window, "\x1b]7501;state=idle:app=opencode\x07");
        assert_eq!(
            *seen.lock_recover(),
            [Some(TerminalStatus::Working), Some(TerminalStatus::Done)]
        );
    }

    /// Antigravity reports `blocked` for a moment while it signs in, before any work.
    #[gpui_kit::test]
    async fn a_blocked_agent_needs_input_and_idle_before_any_work_is_not_done(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_statuses(&view, window);
        start_and_wait(&view, window, "agy");
        feed(&view, window, &report("blocked"));
        feed(&view, window, &report("idle"));
        assert_eq!(
            *seen.lock_recover(),
            [Some(TerminalStatus::NeedsInput), None]
        );
    }

    #[gpui_kit::test]
    async fn a_plain_command_works_then_ends_done_or_failed(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_statuses(&view, window);
        for (command, exit_code) in [("make", 0), ("false", 1), ("sleep", 130)] {
            start_and_wait(&view, window, command);
            end_block(&view, window, command, exit_code);
        }
        assert_eq!(
            *seen.lock_recover(),
            [
                Some(TerminalStatus::Working),
                Some(TerminalStatus::Done),
                None,
                Some(TerminalStatus::Working),
                Some(TerminalStatus::Failed),
                None,
                Some(TerminalStatus::Working),
                // 130: the user interrupted it, so there is nothing to tell them.
                None,
            ]
        );
    }

    #[test]
    fn the_status_query_is_answered_so_agents_report() {
        let mut parser =
            vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
        parser.process(b"\x1b]7501;?\x1b\\");
        assert!(
            parser
                .callbacks()
                .replies
                .starts_with(b"\x1b]7501;?:states=")
        );
    }

    const CLAUDE_TITLE: &[u8] = "\x1b]0;\u{2733} Claude Code\x07\x1b[?25l".as_bytes();

    fn reported_agent(seen: &std::sync::Mutex<Option<RunningProgram>>) -> Option<&'static str> {
        seen.lock_recover()
            .as_ref()
            .and_then(|p| p.agent)
            .map(|a| a.id)
    }

    fn reported_session(seen: &std::sync::Mutex<Option<RunningProgram>>) -> Option<String> {
        seen.lock_recover().as_ref().and_then(|p| p.session.clone())
    }

    #[gpui_kit::test]
    async fn the_sidebar_follows_the_session_name_in_the_window_title(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, seen) = view_reporting_running(cx);
        view.update(window, |v, cx| start_block(v, "claude", cx));
        window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
        window.run_until_parked();
        let mut title = |bytes: &str| {
            view.update(window, |v, cx| v.process_pty_bytes(bytes.as_bytes(), cx));
            window.run_until_parked();
            reported_session(&seen)
        };

        assert_eq!(title("\x1b]0;\u{2733} Claude Code\x07"), None);
        assert_eq!(
            title("\x1b]0;\u{25d0} Login button color\x07").as_deref(),
            Some("Login button color")
        );
        // Full-screen interfaces set it from the alternate screen.
        assert_eq!(
            title("\x1b[?1049h\x1b]0;\u{2733} Fix the footer\x07").as_deref(),
            Some("Fix the footer")
        );
        // The parser splits a title at every `;`; the name keeps them.
        assert_eq!(
            title("\x1b]0;\u{2733} Fix a; then b\x07").as_deref(),
            Some("Fix a; then b")
        );
        // A title is program output of any length: only its start is kept.
        assert_eq!(
            title(&format!("\x1b]2;{}\x07", "x".repeat(100_000))).map(|name| name.len()),
            Some(80)
        );
        // `/clear` starts a new session.
        assert_eq!(title("\x1b]0;\u{2733} Claude Code\x07"), None);
    }

    #[gpui_kit::test]
    async fn a_full_screen_program_is_not_working_while_it_is_open(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_statuses(&view, window);
        view.update(window, |v, cx| start_block(v, "nvim", cx));
        feed(&view, window, "\x1b[?1049h");
        window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
        window.run_until_parked();
        assert_eq!(*seen.lock_recover(), []);

        end_block(&view, window, "nvim", 0);
        assert_eq!(*seen.lock_recover(), [Some(TerminalStatus::Done)]);
    }

    #[gpui_kit::test]
    async fn a_program_that_takes_the_screen_later_stops_counting_as_working(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_statuses(&view, window);
        start_and_wait(&view, window, "man ls");
        feed(&view, window, "\x1b[?1049h");
        assert_eq!(*seen.lock_recover(), [Some(TerminalStatus::Working), None]);

        // It gives the screen back and keeps running.
        feed(&view, window, "\x1b[?1049l");
        // A full-screen program that reports is still believed.
        feed(&view, window, "\x1b[?1049h");
        feed(&view, window, &report("working"));
        assert_eq!(
            *seen.lock_recover(),
            [
                Some(TerminalStatus::Working),
                None,
                Some(TerminalStatus::Working),
                None,
                Some(TerminalStatus::Working),
            ]
        );
    }

    #[gpui_kit::test]
    async fn an_agent_recognised_late_stops_counting_as_working(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_statuses(&view, window);
        start_and_wait(&view, window, "cx");
        view.update(window, |v, cx| {
            v.learn_foreground_programs("blk-cx", &["codex".into()], cx)
        });
        window.run_until_parked();
        assert_eq!(*seen.lock_recover(), [Some(TerminalStatus::Working), None]);
    }

    /// `cx` for `codex` prints nothing that names Codex, so its process does.
    #[gpui_kit::test]
    async fn the_sidebar_learns_an_aliased_agent_from_its_process(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, seen) = view_reporting_running(cx);
        view.update(window, |v, cx| {
            start_block(v, "cx", cx);
            // A thread about another agent must not pass for that agent.
            v.process_pty_bytes(b"\x1b]0;Fix claude hooks | repo\x07", cx);
        });
        window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
        window.run_until_parked();

        view.update(window, |v, cx| {
            v.learn_foreground_programs("blk-cx", &["codex".into(), "node".into()], cx)
        });
        // Two other agents at once say nothing about which one the command is.
        view.update(window, |v, cx| {
            v.learn_foreground_programs("blk-cx", &["aider".into(), "goose".into()], cx)
        });

        assert_eq!(reported_agent(&seen), Some("codex"));
        assert_eq!(reported_session(&seen).as_deref(), Some("Fix claude hooks"));
    }

    /// An agent started through an alias (`cc` for `claude`) is only recognised once it prints
    /// its window title; the sidebar row must learn it then, not only from the typed command.
    #[gpui_kit::test]
    async fn the_sidebar_learns_an_aliased_agent_from_its_output(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, seen) = view_reporting_running(cx);
        view.update(window, |v, cx| start_block(v, "cc", cx));
        window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
        window.run_until_parked();
        assert_eq!(
            seen.lock_recover().as_ref().map(|p| p.command.as_str()),
            Some("cc")
        );
        assert_eq!(reported_agent(&seen), None);

        view.update(window, |v, cx| v.process_pty_bytes(CLAUDE_TITLE, cx));
        window.run_until_parked();
        assert_eq!(
            reported_agent(&seen),
            Some("claude"),
            "the row should show the agent once its output names it"
        );

        view.update(window, |v, cx| v.set_running(false, String::new(), cx));
        assert_eq!(
            *seen.lock_recover(),
            None,
            "an ended command clears the row"
        );
    }

    #[gpui_kit::test]
    async fn the_sidebar_shows_an_agent_recognised_before_the_row_appears(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, seen) = view_reporting_running(cx);
        view.update(window, |v, cx| {
            start_block(v, "cc", cx);
            v.process_pty_bytes(CLAUDE_TITLE, cx);
        });
        window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
        window.run_until_parked();
        assert_eq!(reported_agent(&seen), Some("claude"));
    }

    #[gpui_kit::test]
    async fn the_sidebar_recognises_a_title_split_across_two_reads(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, seen) = view_reporting_running(cx);
        view.update(window, |v, cx| start_block(v, "cc", cx));
        window.executor().advance_clock(RUNNING_INDICATOR_DELAY * 2);
        window.run_until_parked();
        let (first, second) = CLAUDE_TITLE.split_at(8);
        view.update(window, |v, cx| {
            v.process_pty_bytes(first, cx);
            v.process_pty_bytes(second, cx);
        });
        window.run_until_parked();
        assert_eq!(reported_agent(&seen), Some("claude"));
    }

    fn view_without_shell<'a>(
        core: &Arc<oxide_core::Core>,
        cx: &'a mut gpui_kit::TestAppContext,
    ) -> (
        Entity<TerminalSessionView>,
        &'a mut gpui_kit::VisualTestContext,
    ) {
        cx.update(|cx| crate::init_app(core, UiStorage::in_memory(), cx));
        cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                105,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        })
    }

    #[gpui_kit::test]
    async fn a_first_command_runs_as_the_first_block_once_the_shell_has_started(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let (view, window) = view_without_shell(&core, cx);
        let command = if cfg!(windows) {
            "echo ('first-' + (40+2))"
        } else {
            "echo first-$((40+2))"
        };

        view.update_in(window, |v, _, cx| {
            v.run_first_command(command.to_string(), cx)
        });
        view.read_with(window, |v, _| {
            assert_eq!(v.blocks.len(), 1);
            assert_eq!(v.blocks[0].command, command);
            assert!(v.running, "nothing else is typed before it");
        });

        let live = core.start_block_terminal(None).expect("start a shell");
        let output = core.subscribe_terminal(live.id).expect("subscribe");
        view.update_in(window, |v, _, cx| v.shell_started(live.id, cx));
        window.run_until_parked();

        let mut seen = String::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !seen.contains("first-42") && Instant::now() < deadline {
            match output.try_recv() {
                Ok(chunk) => {
                    // ConPTY asks where the cursor is and waits for the answer a terminal gives.
                    for _ in 0..chunk.windows(4).filter(|w| *w == b"\x1b[6n").count() {
                        core.write_terminal(live.id, b"\x1b[1;1R").unwrap();
                    }
                    seen.push_str(&String::from_utf8_lossy(&chunk));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        core.close_terminal(live.id).unwrap();
        assert!(seen.contains("first-42"), "{seen:?}");
    }

    #[gpui_kit::test]
    async fn the_ssh_command_oxide_types_opens_the_ssh_viewport(cx: &mut gpui_kit::TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let user_home = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(user_home.path().join(".ssh")).unwrap();
        std::fs::write(user_home.path().join(".ssh/config"), "Host oxide-test\n").unwrap();
        let core = Arc::new(
            oxide_core::Core::open_with_user_home(temp.path(), user_home.path())
                .expect("open core"),
        );
        let command = core.ssh_command("oxide-test").expect("ssh command");
        assert_eq!(
            classify_ssh_command(&command),
            SshClassification::Interactive {
                target: "oxide-test".to_string()
            }
        );

        let (view, window) = view_without_shell(&core, cx);
        view.update_in(window, |v, _, cx| v.run_first_command(command, cx));
        view.read_with(window, |v, _| {
            assert_eq!(
                v.ssh_session.as_ref().map(|ssh| ssh.target.as_str()),
                Some("oxide-test")
            );
        });
    }

    #[gpui_kit::test]
    async fn only_an_ended_output_shows_the_shell_exited(cx: &mut gpui_kit::TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
        let (view, window) = cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                104,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });

        // The view's channel ended because it fell behind, while its shell still runs.
        if !cfg!(windows) {
            let live = core.start_block_terminal(None).expect("start a shell");
            view.update_in(window, |v, _, cx| {
                v.shell_id = Some(live.id);
                v.output_channel_ended(live.id, cx);
            });
            window.run_until_parked();
            view.read_with(window, |v, _| assert!(!v.closed, "the shell still runs"));
            core.close_terminal(live.id).unwrap();
        }

        // A shell whose output ended, or that Core no longer has, has exited.
        view.update_in(window, |v, _, cx| {
            v.shell_id = Some(999);
            v.output_channel_ended(999, cx);
        });
        window.run_until_parked();
        view.read_with(window, |v, _| assert!(v.closed));
    }

    #[gpui_kit::test]
    async fn a_new_shell_goes_back_to_the_folder_the_old_shell_was_in(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
        let (view, window) = cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                103,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });

        // The old shell exited in /work/app; "Start a new shell" lets go of it first. (Starting
        // the real one would wake the view from Core's threads, which the test scheduler refuses.)
        view.update_in(window, |v, _, _| {
            v.shell_id = Some(41);
            v.shell_cwd = Some("/work/app".into());
            v.closed = true;
            assert_eq!(v.forget_shell(), Some(41));
        });

        // The new shell is sent there by the same `cd` a restored Terminal gets, once.
        view.update_in(window, |v, _, _| {
            assert!(!v.closed);
            let expected = if cfg!(windows) {
                " Set-Location -LiteralPath '/work/app'\r"
            } else {
                " cd -- '/work/app' 2>/dev/null\n"
            };
            assert_eq!(v.take_return_line().as_deref(), Some(expected));
            assert_eq!(v.take_return_line(), None);
        });
    }

    #[test]
    fn formats_dropped_paths_with_shell_quoting_and_trailing_space() {
        let paths = vec![
            PathBuf::from("/tmp/simple.rs"),
            PathBuf::from("/tmp/my folder/it's file.txt"),
        ];
        let posix = format_dropped_paths_text(&paths, false);
        assert_eq!(
            posix.as_deref(),
            Some("'/tmp/simple.rs' '/tmp/my folder/it'\\''s file.txt' ")
        );
        let win = format_dropped_paths_text(&[PathBuf::from("C:\\my dir\\a.txt")], true);
        assert_eq!(win.as_deref(), Some("'C:\\my dir\\a.txt' "));
        assert!(format_dropped_paths_text(&[], false).is_none());
    }

    #[test]
    fn merges_dropped_text_into_composer_preserving_word_boundary() {
        assert_eq!(
            merge_composer_dropped_text("", "'/tmp/a b.rs' "),
            "'/tmp/a b.rs' "
        );
        assert_eq!(
            merge_composer_dropped_text("cat", "'/tmp/a b.rs' "),
            "cat '/tmp/a b.rs' "
        );
        assert_eq!(
            merge_composer_dropped_text("cat ", "'/tmp/a b.rs' "),
            "cat '/tmp/a b.rs' "
        );
    }

    #[test]
    fn translates_pty_keys_with_app_cursor_and_modifiers() {
        let make_event_with_char =
            |key: &str, key_char: Option<&str>, control: bool, alt: bool, shift: bool| {
                KeyDownEvent {
                    keystroke: gpui_kit::Keystroke {
                        modifiers: gpui_kit::Modifiers {
                            control,
                            alt,
                            shift,
                            platform: false,
                            function: false,
                        },
                        key: key.to_string(),
                        key_char: key_char.map(str::to_string),
                    },
                    is_held: false,
                    prefer_character_input: false,
                }
            };
        let make_event = |key: &str, control: bool, alt: bool, shift: bool| {
            make_event_with_char(key, None, control, alt, shift)
        };

        assert_eq!(
            translate_pty_key(&make_event("c", true, false, false), false, false, 0),
            Some(vec![0x03])
        );
        assert_eq!(
            translate_pty_key(&make_event("r", true, false, false), false, false, 0),
            Some(vec![0x12])
        );
        assert_eq!(
            translate_pty_key(&make_event("up", false, false, false), false, false, 0),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("up", false, false, false), true, false, 0),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("up", true, false, false), false, false, 0),
            Some(b"\x1b[1;5A".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("enter", false, false, true), false, false, 0),
            Some(b"\x1b\r".to_vec())
        );
        // Italian macOS Option++ produces ']', Option+Shift++ produces '}';
        // on Windows/Linux Alt+Shift+key keeps the ESC prefix (Meta+shifted char).
        let expected_alt_plus = if cfg!(target_os = "macos") {
            b"]".to_vec()
        } else {
            b"\x1b]".to_vec()
        };
        let expected_alt_shift_plus = if cfg!(target_os = "macos") {
            b"}".to_vec()
        } else {
            b"\x1b}".to_vec()
        };
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("+", Some("]"), false, true, false),
                false,
                false,
                0
            ),
            Some(expected_alt_plus)
        );
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("+", Some("}"), false, true, true),
                false,
                false,
                0
            ),
            Some(expected_alt_shift_plus)
        );
        // US macOS Option+b produces non-ASCII '∫' in key_char; keep sending Meta+b (ESC b).
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("b", Some("∫"), false, true, false),
                false,
                false,
                0
            ),
            Some(b"\x1bb".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("b", false, true, false), false, false, 0),
            Some(b"\x1bb".to_vec())
        );
        // Caps Lock uppercases letters when Shift/Ctrl/Alt are not held (macOS key_char stays lowercase).
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("a", Some("a"), false, false, false),
                false,
                true,
                0
            ),
            Some(b"A".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("è", Some("è"), false, false, false),
                false,
                true,
                0
            ),
            Some("È".as_bytes().to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("1", Some("1"), false, false, false),
                false,
                true,
                0
            ),
            Some(b"1".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("a", Some("a"), false, false, true),
                false,
                true,
                0
            ),
            Some(b"a".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("c", true, false, false), false, true, 0),
            Some(vec![0x03])
        );
        // Extended Ctrl combos.
        assert_eq!(
            translate_pty_key(&make_event("/", true, false, false), false, false, 0),
            Some(vec![0x1f])
        );
        assert_eq!(
            translate_pty_key(&make_event("space", true, false, false), false, false, 0),
            Some(vec![0x00])
        );
        assert_eq!(
            translate_pty_key(&make_event("[", true, false, false), false, false, 0),
            Some(vec![0x1b])
        );
        assert_eq!(
            translate_pty_key(&make_event("\\", true, false, false), false, false, 0),
            Some(vec![0x1c])
        );
        assert_eq!(
            translate_pty_key(&make_event("]", true, false, false), false, false, 0),
            Some(vec![0x1d])
        );
        assert_eq!(
            translate_pty_key(&make_event("^", true, false, true), false, false, 0),
            Some(vec![0x1e])
        );
        assert_eq!(
            translate_pty_key(&make_event("_", true, false, true), false, false, 0),
            Some(vec![0x1f])
        );
        assert_eq!(
            translate_pty_key(
                &make_event("backspace", true, false, false),
                false,
                false,
                0
            ),
            Some(vec![0x08])
        );
        // Modified Delete / Insert / PageUp / PageDown.
        assert_eq!(
            translate_pty_key(&make_event("delete", false, true, false), false, false, 0),
            Some(b"\x1b[3;3~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("delete", true, false, false), false, false, 0),
            Some(b"\x1b[3;5~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("delete", false, false, true), false, false, 0),
            Some(b"\x1b[3;2~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("pageup", false, false, true), false, false, 0),
            Some(b"\x1b[5;2~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("pagedown", true, false, false), false, false, 0),
            Some(b"\x1b[6;5~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("insert", false, true, false), false, false, 0),
            Some(b"\x1b[2;3~".to_vec())
        );
        // Modified F1-F12.
        assert_eq!(
            translate_pty_key(&make_event("f1", false, false, true), false, false, 0),
            Some(b"\x1b[1;2P".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f2", false, true, false), false, false, 0),
            Some(b"\x1b[1;3Q".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f3", true, false, false), false, false, 0),
            Some(b"\x1b[1;5R".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f4", true, false, true), false, false, 0),
            Some(b"\x1b[1;6S".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f5", false, false, true), false, false, 0),
            Some(b"\x1b[15;2~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f6", false, true, false), false, false, 0),
            Some(b"\x1b[17;3~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f7", true, false, false), false, false, 0),
            Some(b"\x1b[18;5~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f8", true, true, false), false, false, 0),
            Some(b"\x1b[19;7~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f9", false, false, true), false, false, 0),
            Some(b"\x1b[20;2~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f10", false, true, false), false, false, 0),
            Some(b"\x1b[21;3~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f11", true, false, false), false, false, 0),
            Some(b"\x1b[23;5~".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("f12", true, false, true), false, false, 0),
            Some(b"\x1b[24;6~".to_vec())
        );
        // Modified arrows / Home / End & Tab / Shift+Tab.
        assert_eq!(
            translate_pty_key(&make_event("down", false, true, false), false, false, 0),
            Some(b"\x1b[1;3B".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("home", false, false, true), false, false, 0),
            Some(b"\x1b[1;2H".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("end", true, false, false), false, false, 0),
            Some(b"\x1b[1;5F".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("tab", false, false, false), false, false, 0),
            Some(b"\t".to_vec())
        );
        assert_eq!(
            translate_pty_key(&make_event("tab", false, false, true), false, false, 0),
            Some(b"\x1b[Z".to_vec())
        );
    }

    #[test]
    fn translates_pty_keys_with_kitty_disambiguate() {
        let make_event_with_char =
            |key: &str, key_char: Option<&str>, control: bool, alt: bool, shift: bool| {
                KeyDownEvent {
                    keystroke: gpui_kit::Keystroke {
                        modifiers: gpui_kit::Modifiers {
                            control,
                            alt,
                            shift,
                            platform: false,
                            function: false,
                        },
                        key: key.to_string(),
                        key_char: key_char.map(str::to_string),
                    },
                    is_held: false,
                    prefer_character_input: false,
                }
            };
        let make_event = |key: &str, control: bool, alt: bool, shift: bool| {
            make_event_with_char(key, None, control, alt, shift)
        };

        // Escape is always disambiguated as CSI 27 u.
        assert_eq!(
            translate_pty_key(
                &make_event("escape", false, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[27u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("escape", false, false, true),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[27;2u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("escape", true, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[27;5u".to_vec())
        );

        // Unmodified Enter, Tab, Backspace, and plain text remain legacy under flag 1.
        assert_eq!(
            translate_pty_key(
                &make_event("enter", false, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("tab", false, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\t".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("backspace", false, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(vec![0x7f])
        );
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("a", Some("a"), false, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"a".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event_with_char("a", Some("A"), false, false, true),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"A".to_vec())
        );

        // Modified Enter, Tab, Backspace, and F3 use Kitty disambiguated encodings.
        assert_eq!(
            translate_pty_key(
                &make_event("enter", false, false, true),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("enter", true, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[13;5u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("tab", false, false, true),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[9;2u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("backspace", true, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[127;5u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("backspace", false, true, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[127;3u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("f3", false, false, true),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[13;2~".to_vec())
        );

        // Ctrl and Alt combos use CSI u with Unicode codepoint.
        assert_eq!(
            translate_pty_key(
                &make_event("c", true, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[99;5u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("c", true, false, true),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[99;6u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("[", true, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[91;5u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("space", true, false, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[32;5u".to_vec())
        );
        assert_eq!(
            translate_pty_key(
                &make_event("b", false, true, false),
                false,
                false,
                KITTY_DISAMBIGUATE
            ),
            Some(b"\x1b[98;3u".to_vec())
        );
        if cfg!(target_os = "macos") {
            assert_eq!(
                translate_pty_key(
                    &make_event_with_char("+", Some("]"), false, true, false),
                    false,
                    false,
                    KITTY_DISAMBIGUATE
                ),
                Some(b"]".to_vec())
            );
        }
    }

    #[test]
    fn kitty_keyboard_protocol_query_push_pop_set_and_alt_screen_stacks() {
        if cfg!(windows) {
            return;
        }
        let mut parser =
            vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
        let feed_and_take_replies =
            |parser: &mut vt100::Parser<TerminalQueryHandler>, bytes: &[u8]| -> Vec<u8> {
                parser.process(bytes);
                std::mem::take(&mut parser.callbacks_mut().replies)
            };

        // Initial query reports 0.
        assert_eq!(feed_and_take_replies(&mut parser, b"\x1b[?u"), b"\x1b[?0u");

        // Push flag 1 -> query replies 1.
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[>1u\x1b[?u"),
            b"\x1b[?1u"
        );

        // Unsupported bits are masked off (31 -> 1).
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[>31u\x1b[?u"),
            b"\x1b[?1u"
        );

        // Push 0 disables until popped.
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[>0u\x1b[?u"),
            b"\x1b[?0u"
        );
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[<u\x1b[?u"),
            b"\x1b[?1u"
        );

        // Pop remaining entries and over-pop safely floors at 0.
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[<10u\x1b[?u"),
            b"\x1b[?0u"
        );

        // Set mode 1 (replace), mode 2 (union), mode 3 (clear), omitted mode (defaults to 1).
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[=1;1u\x1b[?u"),
            b"\x1b[?1u"
        );
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[=1;3u\x1b[?u"),
            b"\x1b[?0u"
        );
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[=1;2u\x1b[?u"),
            b"\x1b[?1u"
        );
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[=0u\x1b[?u"),
            b"\x1b[?0u"
        );

        // Separate stacks for main screen vs alternate screen.
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[?1049h\x1b[>1u\x1b[?u"),
            b"\x1b[?1u"
        );
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[?1049l\x1b[?u"),
            b"\x1b[?0u"
        );
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[?1049h\x1b[?u"),
            b"\x1b[?1u"
        );

        // DECSTR soft reset clears the current screen's stack.
        assert_eq!(
            feed_and_take_replies(&mut parser, b"\x1b[!p\x1b[?u"),
            b"\x1b[?0u"
        );

        // Stack depth cap does not grow unboundedly.
        for _ in 0..100 {
            parser.process(b"\x1b[>1u");
        }
        assert!(parser.callbacks().kitty_keyboard.alt.len() <= KITTY_STACK_LIMIT);
    }

    #[gpui_kit::test]
    async fn up_and_down_arrows_cycle_command_history_and_restore_draft(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (view, window) = cx.add_window_view(|window, cx| {
            let mut v = TerminalSessionView::new(
                99,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            v.history = vec![
                CommandHistory {
                    command: "echo one".into(),
                    at: 100,
                    exit_code: Some(0),
                },
                CommandHistory {
                    command: "echo two".into(),
                    at: 200,
                    exit_code: Some(0),
                },
            ];
            v.composer.update(cx, |input, cx| {
                set_command_line(input, "draft cmd", window, cx);
            });
            v.focus_composer(window, cx);
            v
        });

        window.run_until_parked();
        window.simulate_keystrokes("up");
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo two");
        });

        window.simulate_keystrokes("up");
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo one");
        });

        window.simulate_keystrokes("down");
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo two");
        });

        window.simulate_keystrokes("down");
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "draft cmd");
        });
    }

    #[test]
    fn history_popup_layout_anchors_at_cursor_and_clamps_to_pane() {
        // Empty composer: aligns with composer text origin (34px).
        let (left, width) = history_popup_layout(900.0, 0, 7.8);
        assert_eq!(left, 34.0);
        assert_eq!(width, 520.0);

        // Mid-line cursor shifts popup right to follow the caret.
        let (left_mid, width_mid) = history_popup_layout(900.0, 20, 7.8);
        assert!((left_mid - (34.0 + 20.0 * 7.8)).abs() < 0.01);
        assert_eq!(width_mid, 520.0);

        // Long line clamps so the popup stays inside the right edge margin.
        let (left_far, width_far) = history_popup_layout(900.0, 120, 7.8);
        assert_eq!(left_far, 900.0 - 520.0 - 14.0);
        assert_eq!(width_far, 520.0);

        // Narrow split pane shrinks popup width and stays within margins.
        let (left_narrow, width_narrow) = history_popup_layout(360.0, 10, 7.8);
        assert_eq!(width_narrow, 360.0 - 28.0);
        assert_eq!(left_narrow, 14.0);
    }

    #[gpui_kit::test]
    async fn ctrl_r_opens_anchored_history_modal_and_handles_navigation_and_escape(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (view, window) = cx.add_window_view(|window, cx| {
            let mut v = TerminalSessionView::new(
                101,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            v.history = vec![
                CommandHistory {
                    command: "echo alpha".into(),
                    at: 100,
                    exit_code: Some(0),
                },
                CommandHistory {
                    command: "echo beta".into(),
                    at: 200,
                    exit_code: Some(0),
                },
            ];
            v.composer.update(cx, |input, cx| {
                set_command_line(input, "keep", window, cx);
            });
            v.focus_composer(window, cx);
            v
        });

        window.run_until_parked();
        let history_key = if cfg!(target_os = "macos") {
            "cmd-r"
        } else {
            "ctrl-r"
        };
        if cfg!(target_os = "macos") {
            window.simulate_keystrokes("ctrl-r");
            window.run_until_parked();
            view.read_with(window, |v, _| {
                assert!(v.history_modal.is_none());
            });
        }
        window.simulate_keystrokes(history_key);
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(v.history_modal.is_some());
        });

        // Escape dismisses the anchored popover and leaves composer untouched.
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert!(v.history_modal.is_none());
            assert_eq!(v.composer.read(cx).value(), "keep");
        });

        // Reopen with history shortcut, move down to the second entry ("echo alpha"), and press Enter.
        window.simulate_keystrokes(history_key);
        window.run_until_parked();
        window.simulate_keystrokes("down enter");
        window.run_until_parked();
        view.read_with(window, |v, cx| {
            assert!(v.history_modal.is_none());
            assert_eq!(v.composer.read(cx).value(), "echo alpha");
        });
    }

    #[gpui_kit::test]
    async fn history_persists_across_sessions_and_tabs_even_with_restore_disabled(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::open(temp.path());
        crate::workspace::session::set_restore_session(&storage, false);
        cx.update(|cx| {
            crate::init_app(&core, storage.clone(), cx);
        });

        let (tab1, window1) = cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                201,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });
        window1.run_until_parked();

        record_shared_history_entry(
            &storage,
            CommandHistory {
                command: "cargo test --workspace".into(),
                at: 500,
                exit_code: Some(0),
            },
        );
        // Re-toggling restore_session off must preserve command history.
        crate::workspace::session::set_restore_session(&storage, false);

        // An already-open second tab sees shared history via the modal without polluting its own Up/Down history.
        tab1.update(window1, |v, cx| {
            assert!(
                v.shared_history(cx)
                    .iter()
                    .any(|entry| entry.command == "cargo test --workspace")
            );
            assert!(
                !v.history
                    .iter()
                    .any(|entry| entry.command == "cargo test --workspace")
            );
        });

        // A fresh UiStorage reopened from disk (simulating app restart) also restores it.
        storage.flush_sync();
        let reopened = UiStorage::open(temp.path());
        let loaded = load_shared_history(&reopened);
        assert!(
            loaded
                .iter()
                .any(|entry| entry.command == "cargo test --workspace")
        );
    }

    #[gpui_kit::test]
    async fn up_arrow_history_is_isolated_per_terminal_and_survives_shared_modal(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        struct TwoTerminals {
            active: Entity<TerminalSessionView>,
            tab1: Entity<TerminalSessionView>,
            tab2: Entity<TerminalSessionView>,
        }
        impl Render for TwoTerminals {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.active.clone())
            }
        }

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::open(temp.path());
        cx.update(|cx| {
            crate::init_app(&core, storage.clone(), cx);
        });

        let (tabs, window) = cx.add_window_view(|window, cx| {
            let tab1 = cx.new(|cx| {
                let mut v = TerminalSessionView::new(
                    301,
                    None,
                    None,
                    None,
                    false,
                    Arc::new(|_, _| {}),
                    Arc::new(|_, _| {}),
                    Arc::new(|_, _| {}),
                    window,
                    cx,
                );
                v.shell_id = Some(901);
                v
            });
            let tab2 = cx.new(|cx| {
                let mut v = TerminalSessionView::new(
                    302,
                    None,
                    None,
                    None,
                    false,
                    Arc::new(|_, _| {}),
                    Arc::new(|_, _| {}),
                    Arc::new(|_, _| {}),
                    window,
                    cx,
                );
                v.shell_id = Some(902);
                v
            });
            TwoTerminals {
                active: tab1.clone(),
                tab1,
                tab2,
            }
        });
        window.run_until_parked();

        let (tab1, tab2) = tabs.read_with(window, |t, _| (t.tab1.clone(), t.tab2.clone()));

        tab1.update_in(window, |v, window, cx| {
            v.submit_command("echo from-first", window, cx);
        });
        window.run_until_parked();

        tabs.update_in(window, |t, window, cx| {
            t.active = t.tab2.clone();
            t.tab2.update(cx, |v, cx| {
                v.submit_command("echo from-second", window, cx);
                v.focus_composer(window, cx);
            });
            cx.notify();
        });
        window.run_until_parked();

        window.simulate_keystrokes("up");
        window.run_until_parked();
        tab2.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-second");
        });

        // Switch back to the first terminal and press Up: must recall its own command.
        tabs.update_in(window, |t, window, cx| {
            t.active = t.tab1.clone();
            t.tab1.update(cx, |v, cx| {
                v.focus_composer(window, cx);
            });
            cx.notify();
        });
        window.run_until_parked();
        window.simulate_keystrokes("up");
        window.run_until_parked();
        tab1.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-first");
        });
        window.simulate_keystrokes("up");
        window.run_until_parked();
        tab1.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-first");
        });

        // Opening the shared history modal in tab1 exposes both commands without mutating tab1's Up/Down history.
        let history_key = if cfg!(target_os = "macos") {
            "cmd-r"
        } else {
            "ctrl-r"
        };
        window.simulate_keystrokes(history_key);
        window.run_until_parked();
        tab1.read_with(window, |v, cx| {
            assert!(v.history_modal.is_some());
            let shared = v.shared_history(cx);
            assert!(shared.iter().any(|e| e.command == "echo from-first"));
            assert!(shared.iter().any(|e| e.command == "echo from-second"));
        });
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        tab1.update_in(window, |v, window, cx| {
            v.composer.update(cx, |input, cx| {
                set_command_line(input, "", window, cx);
            });
            v.focus_composer(window, cx);
        });
        window.run_until_parked();
        window.simulate_keystrokes("up");
        window.run_until_parked();
        tab1.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-first");
        });

        // A brand-new tab starts with the merged chronological history from earlier terminals,
        // supporting both Up/Down navigation and inline autocomplete.
        let tab3 = window.update(|window, cx| {
            cx.new(|cx| {
                TerminalSessionView::new(
                    303,
                    None,
                    None,
                    None,
                    false,
                    Arc::new(|_, _| {}),
                    Arc::new(|_, _| {}),
                    Arc::new(|_, _| {}),
                    window,
                    cx,
                )
            })
        });
        tab3.read_with(window, |v, cx| {
            assert_eq!(
                v.history
                    .iter()
                    .map(|e| e.command.as_str())
                    .collect::<Vec<_>>(),
                vec!["echo from-first", "echo from-second"]
            );
            let shared = v.shared_history(cx);
            assert!(shared.iter().any(|e| e.command == "echo from-first"));
            assert!(shared.iter().any(|e| e.command == "echo from-second"));
        });
        tabs.update_in(window, |t, window, cx| {
            t.active = tab3.clone();
            tab3.update(cx, |v, cx| {
                v.focus_composer(window, cx);
            });
            cx.notify();
        });
        window.run_until_parked();
        window.simulate_keystrokes("up");
        window.run_until_parked();
        tab3.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-second");
        });
        window.simulate_keystrokes("up");
        window.run_until_parked();
        tab3.read_with(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-first");
        });
        tab3.update_in(window, |v, window, cx| {
            v.composer.update(cx, |input, cx| {
                set_command_line(input, "e", window, cx);
            });
        });
        window.run_until_parked();
        tab3.read_with(window, |v, cx| {
            assert_eq!(v.inline_suggestion(cx).as_deref(), Some("echo from-second"));
        });

        // Reopening from disk restores each terminal's own history.
        storage.flush_sync();
        let reopened = UiStorage::open(temp.path());
        cx.update(|cx| {
            crate::init_app(&core, reopened, cx);
        });
        let (tab1_restored, window1_restored) = cx.add_window_view(|window, cx| {
            let v = TerminalSessionView::new(
                301,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            v.focus_composer(window, cx);
            v
        });
        window1_restored.run_until_parked();
        window1_restored.simulate_keystrokes("up");
        window1_restored.run_until_parked();
        tab1_restored.read_with(window1_restored, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-first");
        });

        let (tab2_restored, window2_restored) = cx.add_window_view(|window, cx| {
            let v = TerminalSessionView::new(
                302,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            v.focus_composer(window, cx);
            v
        });
        window2_restored.run_until_parked();
        window2_restored.simulate_keystrokes("up");
        window2_restored.run_until_parked();
        tab2_restored.read_with(window2_restored, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo from-second");
        });
    }

    #[test]
    fn load_terminal_history_prefers_per_tab_key_and_falls_back_to_restored_blocks() {
        let storage = UiStorage::in_memory();
        let restored = PersistedTerminalSession {
            cwd: None,
            blocks: vec![TerminalSessionBlock {
                command: "echo block".into(),
                output: String::new(),
                exit_code: Some(0),
                at: 100,
                completed_at: 110,
            }],
        };

        let from_blocks = load_terminal_history(&storage, "401", Some(&restored));
        assert_eq!(from_blocks.len(), 1);
        assert_eq!(from_blocks[0].command, "echo block");

        record_shared_history_entry(
            &storage,
            CommandHistory {
                command: "echo shared".into(),
                at: 150,
                exit_code: Some(0),
            },
        );
        let from_shared = load_terminal_history(&storage, "402", None);
        assert_eq!(from_shared.len(), 1);
        assert_eq!(from_shared[0].command, "echo shared");

        storage.write(
            &keys::terminal_history("401"),
            &vec![CommandHistory {
                command: "echo dedicated".into(),
                at: 200,
                exit_code: Some(0),
            }],
        );
        let from_key = load_terminal_history(&storage, "401", Some(&restored));
        assert_eq!(from_key.len(), 1);
        assert_eq!(from_key[0].command, "echo dedicated");
    }

    #[gpui_kit::test]
    async fn block_start_resets_fullscreen_parser_cursor_for_dsr(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (view, window) = cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                102,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });

        window.run_until_parked();
        view.update(window, |v, cx| {
            // Simulate prior command output pushing the cursor down to row 10.
            v.process_pty_bytes(b"\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\nhello", cx);
            assert!(v.fullscreen_parser.screen().cursor_position().0 >= 9);

            // New block starts: fullscreen_parser resets to (0, 0), so DSR \x1b[6n reports row 1, col 1.
            v.process_pty_bytes(b"\x1b]633;Oxide;tok-next;start\x07\x1b[6n", cx);
            assert_eq!(v.fullscreen_parser.screen().cursor_position(), (0, 0));
        });
    }

    #[gpui_kit::test]
    async fn tab_and_arrows_keep_the_chosen_completion_in_view(cx: &mut gpui_kit::TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        cx.update(|cx| crate::init_app(&core, UiStorage::in_memory(), cx));
        let (view, window) = cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                104,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });
        window.run_until_parked();
        let items: Vec<String> = (0..40).map(|ix| format!("tools/file{ix:02}.py")).collect();
        view.update(window, |this, cx| {
            this.completion = CompletionMenu::new("tools/", 0, 6, items);
            cx.notify();
        });
        window.run_until_parked();

        let assert_visible = |window: &mut gpui_kit::VisualTestContext, when: &str| {
            let menu = window.debug_bounds("completion-menu").expect("menu drawn");
            let row = window
                .debug_bounds("completion-selected")
                .expect("row drawn");
            assert!(
                row.top() >= menu.top() && row.bottom() <= menu.bottom(),
                "{when}: the chosen row {row:?} is outside the menu {menu:?}"
            );
        };
        let selected = |window: &mut gpui_kit::VisualTestContext| {
            view.update(window, |this, _| {
                this.completion.as_ref().and_then(|m| m.selected)
            })
        };
        view.update_in(window, |this, window, cx| this.focus_composer(window, cx));
        window.run_until_parked();
        // Tab down past the rows the menu first shows.
        for _ in 0..30 {
            window.simulate_keystrokes("tab");
            window.run_until_parked();
        }
        assert_eq!(selected(window), Some(29));
        assert_visible(window, "after Tab");
        // Shift+Tab wraps to the last row.
        for _ in 0..30 {
            window.simulate_keystrokes("shift-tab");
            window.run_until_parked();
        }
        assert_eq!(selected(window), Some(39));
        assert_visible(window, "after Shift+Tab");
        // The Up arrow back to the top rows.
        for _ in 0..38 {
            window.simulate_keystrokes("up");
            window.run_until_parked();
        }
        assert_eq!(selected(window), Some(1));
        assert_visible(window, "after Up");
    }

    #[gpui_kit::test]
    async fn clicking_empty_terminal_area_focuses_composer(cx: &mut gpui_kit::TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (view, window) = cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                103,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });
        window.run_until_parked();

        // Click in the empty scroll area above the composer.
        window.simulate_mouse_down(
            point(px(100.), px(100.)),
            MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        window.simulate_mouse_up(
            point(px(100.), px(100.)),
            MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        window.run_until_parked();

        let focused = window.update(|window, cx| {
            view.read(cx)
                .composer
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        });
        assert!(
            focused,
            "clicking an empty area of an idle terminal should focus the composer"
        );
    }

    #[test]
    fn block_copy_extracts_command_and_output() {
        let mut block = CommandBlock::new("t-1".into(), "echo hello".into(), 4, 40);
        assert_eq!(block_output_text(&block), "");
        assert_eq!(block_command_and_output(&block), "echo hello");

        oxide_core::LockExt::lock_recover(&*block.parser).process(b"hello\r\nworld");
        block.has_visible_output = true;

        assert_eq!(block_output_text(&block), "hello\nworld");
        assert_eq!(block_command_and_output(&block), "echo hello\nhello\nworld");
    }

    #[gpui_kit::test]
    async fn bench_terminal_burst(cx: &mut gpui_kit::TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (view, window) = cx.add_window_view(|window, cx| {
            let mut v = TerminalSessionView::new(
                104,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            let mut block = CommandBlock::new("blk-burst".into(), "cat 25mb".into(), 40, 140);
            block.started = true;
            v.blocks.push(block);
            v.active_token = Some("blk-burst".into());
            v.running = true;
            v
        });
        window.run_until_parked();

        let line = "\x1b[32mINFO\x1b[0m │ 2026-12-04T17:00:00Z worker_pool::dispatch \
                    processed batch_id=00042 status=ok latency_us=184 \
                    box=┌───┬───┐ payload=0123456789abcdef0123456789abcdef\
                    0123456789abcdef0123456789abcdef0123456789abcdef\r\n";
        let mut chunk_64k = Vec::with_capacity(64 * 1024 + line.len());
        while chunk_64k.len() < 64 * 1024 {
            chunk_64k.extend_from_slice(line.as_bytes());
        }

        let total_target: usize = if cfg!(debug_assertions) {
            512 * 1024
        } else {
            25 * 1024 * 1024
        };
        let chunks_needed = total_target.div_ceil(chunk_64k.len());
        let total_bytes = chunks_needed * chunk_64k.len();

        let t0 = Instant::now();
        view.update(window, |v, cx| {
            for _ in 0..chunks_needed {
                v.process_pty_bytes(&chunk_64k, cx);
            }
        });
        let elapsed = t0.elapsed();
        let mb_per_sec = (total_bytes as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
        eprintln!(
            "PERF-02 single-pass process_pty_bytes ({:.2} MiB): {:.2} ms ({:.1} MB/s)",
            total_bytes as f64 / (1024.0 * 1024.0),
            elapsed.as_secs_f64() * 1000.0,
            mb_per_sec
        );
        view.read_with(window, |v, _| {
            assert_eq!(v.fullscreen_parser.screen().cursor_position(), (0, 0));
            assert!(v.blocks[0].has_visible_output);
        });
        #[cfg(not(debug_assertions))]
        assert!(
            mb_per_sec >= 45.0,
            "single-pass ingestion throughput was {mb_per_sec:.1} MB/s, expected >= 45.0 MB/s"
        );

        // Part B: live byte bridge turn latency under a 20 MiB burst.
        let bridge_target = if cfg!(debug_assertions) {
            512 * 1024
        } else {
            20 * 1024 * 1024
        };
        let slab_count = bridge_target / chunk_64k.len();
        let slabs: std::collections::VecDeque<Vec<u8>> =
            (0..slab_count).map(|_| chunk_64k.clone()).collect();
        let queue = Arc::new(crate::bridge::ByteQueue {
            state: std::sync::Mutex::new(crate::bridge::ByteQueueState {
                chunks: slabs,
                queued_bytes: slab_count * chunk_64k.len(),
                closed: true,
                cancelled: false,
                waker: None,
            }),
        });

        let ended = Rc::new(Cell::new(false));
        let ended_cb = Rc::clone(&ended);
        let max_turn = Rc::new(Cell::new(Duration::ZERO));
        let max_turn_cb = Rc::clone(&max_turn);
        view.update(window, |v, cx| {
            v._bridge_tasks.push(crate::bridge::deliver_byte_batches(
                queue,
                cx,
                move |this, chunk, cx| {
                    let turn_start = Instant::now();
                    this.process_pty_bytes(chunk, cx);
                    let d = turn_start.elapsed();
                    if d > max_turn_cb.get() {
                        max_turn_cb.set(d);
                    }
                },
                move |_, _| ended_cb.set(true),
            ));
        });
        window.run_until_parked();
        while !ended.get() {
            window.executor().advance_clock(Duration::from_millis(2));
            window.run_until_parked();
        }
        assert!(ended.get(), "byte bridge did not finish");
        let max_turn_ms = max_turn.get().as_secs_f64() * 1000.0;
        eprintln!(
            "PERF-02 byte_bridge ({:.2} MiB) max single UI turn: {max_turn_ms:.2} ms",
            (slab_count * chunk_64k.len()) as f64 / (1024.0 * 1024.0)
        );
        #[cfg(not(debug_assertions))]
        assert!(
            max_turn_ms < 16.0,
            "max single UI turn was {max_turn_ms:.2} ms, expected < 16.0 ms"
        );
    }

    #[gpui_kit::test]
    async fn resize_pty_rewrap_does_not_stall_ui(cx: &mut gpui_kit::TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let block_output_target = if cfg!(debug_assertions) {
            16 * 1024
        } else {
            256 * 1024
        };
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let mut block_output = String::with_capacity(block_output_target + line.len());
        while block_output.len() < block_output_target {
            block_output.push_str(line);
        }

        let (view, window) = cx.add_window_view(|window, cx| {
            let mut v = TerminalSessionView::new(
                105,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            );
            v.pty_rows = 40;
            v.pty_cols = 140;
            for i in 0..24 {
                let mut block = CommandBlock::new(format!("fin-{i}"), format!("cmd-{i}"), 40, 140);
                block.started = true;
                block.ended = true;
                block.output = block_output.clone();
                compact_finished_block(&mut block, 40, 140);
                v.blocks.push(block);
            }
            v
        });
        window.run_until_parked();

        let mut max_resize = Duration::ZERO;
        for cols in [130u16, 125, 120, 115, 110] {
            view.update(window, |v, cx| {
                let t0 = Instant::now();
                v.resize_pty(40, cols, cx);
                max_resize = max_resize.max(t0.elapsed());
            });
        }
        eprintln!(
            "PERF-03 5 rapid resize_pty calls over 24 finished blocks: max_single={:.3} ms",
            max_resize.as_secs_f64() * 1000.0
        );
        #[cfg(not(debug_assertions))]
        assert!(
            max_resize < Duration::from_millis(5),
            "resize_pty stalled UI for {max_resize:?}, expected < 5ms"
        );

        window
            .executor()
            .advance_clock(REWRAP_DEBOUNCE + Duration::from_millis(20));
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert_eq!(v.blocks.len(), 24);
            for block in &v.blocks {
                assert_eq!(block.wrapped_cols, 110);
                let cached = block.screen_cache.as_ref().expect("screen_cache populated");
                let screen = cached.borrow();
                assert_eq!(screen.size().1.get(), 110);
                assert!(screen.scrollback_len() <= FINISHED_BLOCK_SCROLLBACK);
                let parser_sb = oxide_core::LockExt::lock_recover(&*block.parser)
                    .screen()
                    .scrollback_len();
                assert_eq!(parser_sb, 0);
            }
        });
    }

    #[test]
    fn encode_pty_paste_sanitizes_escape_sequences_in_bracketed_mode() {
        assert_eq!(encode_pty_paste("hello", true), b"\x1b[200~hello\x1b[201~");
        assert_eq!(encode_pty_paste("hello\x1b[201~", false), b"hello\x1b[201~");

        for malicious in [
            "safe\x1b[201~id\r",
            "safe\u{009b}201~id\r",
            "\x1b[\x1b[201~201~id\r",
        ] {
            let encoded = encode_pty_paste(malicious, true);
            assert!(encoded.starts_with(b"\x1b[200~"));
            assert!(encoded.ends_with(b"\x1b[201~"));
            let payload = &encoded[b"\x1b[200~".len()..encoded.len() - b"\x1b[201~".len()];
            let payload_str = std::str::from_utf8(payload).unwrap();
            assert!(!payload_str.contains('\x1b'));
            assert!(!payload_str.contains('\u{009b}'));
            assert!(!payload_str.contains("\x1b[201~"));
            assert!(!payload_str.contains("\u{009b}201~"));
        }
    }

    #[gpui_kit::test]
    async fn enter_without_shift_does_not_insert_newline_in_composer(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let (view, window) = cx.add_window_view(|window, cx| {
            TerminalSessionView::new(
                104,
                None,
                None,
                None,
                false,
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                Arc::new(|_, _| {}),
                window,
                cx,
            )
        });
        window.run_until_parked();
        window.update(|window, cx| {
            view.update(cx, |v, cx| v.focus_composer(window, cx));
        });
        window.run_until_parked();

        // Plain Enter must not insert a newline even when shell_id is None (submit returns early).
        window.simulate_input("./start.sh");
        window.simulate_keystrokes("enter");
        window.simulate_input(" q8-1m");
        window.run_until_parked();

        window.read_entity(&view, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "./start.sh q8-1m");
        });

        // Shift+Enter still inserts a newline for intentional multi-line commands.
        window.simulate_keystrokes("shift-enter");
        window.simulate_input("echo next");
        window.run_until_parked();

        window.read_entity(&view, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "./start.sh q8-1m\necho next");
        });
    }

    #[test]
    fn clipboard_paths_prefers_external_paths_and_images_over_companion_text() {
        let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
        let mut entries: Vec<_> = ClipboardItem::new_string("photo.png".to_string())
            .into_entries()
            .collect();
        entries.push(ClipboardEntry::ExternalPaths(ExternalPaths(
            vec![PathBuf::from("/tmp/photo.png")].into(),
        )));
        entries.push(ClipboardEntry::Image(png.clone()));
        assert_eq!(
            clipboard_paths_from_entries(&entries),
            vec![PathBuf::from("/tmp/photo.png")]
        );

        let mut image_with_name: Vec<_> = ClipboardItem::new_string("image.png".to_string())
            .into_entries()
            .collect();
        image_with_name.push(ClipboardEntry::Image(png));
        let materialized = clipboard_paths_from_entries(&image_with_name);
        assert_eq!(materialized.len(), 1);
        assert!(materialized[0].extension().is_some_and(|e| e == "png"));
        std::fs::remove_file(&materialized[0]).expect("remove materialized temp image");

        let text_only: Vec<_> = ClipboardItem::new_string("just text".to_string())
            .into_entries()
            .collect();
        assert!(clipboard_paths_from_entries(&text_only).is_empty());
    }

    fn recorded_sightings(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
    ) -> Arc<std::sync::Mutex<Vec<PullRequestSighting>>> {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        window.update(|_, cx| {
            cx.subscribe(view, move |_, event: &PullRequestSighting, _| {
                record.lock_recover().push(event.clone());
            })
            .detach();
        });
        seen
    }

    /// Feeds output and lets the link scan run.
    fn show(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
        bytes: &str,
    ) {
        feed(view, window, bytes);
        window.executor().advance_clock(LINK_SCAN_DELAY * 2);
        window.run_until_parked();
    }

    fn linked(seen: &std::sync::Mutex<Vec<PullRequestSighting>>) -> Vec<String> {
        seen.lock_recover()
            .iter()
            .filter_map(|sighting| match sighting {
                PullRequestSighting::Link { url, .. } => Some(url.clone()),
                PullRequestSighting::TurnEnded { .. } => None,
            })
            .collect()
    }

    #[gpui_kit::test]
    async fn a_pull_request_link_in_a_commands_output_is_sighted_once(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_sightings(&view, window);
        start_and_wait(&view, window, "gh pr create --fill");

        show(
            &view,
            window,
            "Creating pull request\r\nhttps://github.com/Octo/Repo/pull/7\r\n",
        );
        show(&view, window, "https://github.com/octo/repo/pull/7\r\n");

        assert_eq!(linked(&seen), ["https://github.com/octo/repo/pull/7"]);
    }

    #[gpui_kit::test]
    async fn links_an_agent_wraps_or_hides_behind_text_are_sighted(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_sightings(&view, window);
        start_and_wait(&view, window, "claude");

        // A full-screen interface cuts the link itself and indents the rest.
        show(
            &view,
            window,
            "\x1b[?1049h\x1b[2J\x1b[3;1H  Opened the pull request: https://github.com/an-organisation/a-long-repo\x1b[4;1H  sitory-name/pull/12",
        );
        // Clickable text in place of the URL.
        show(
            &view,
            window,
            "\x1b[8;1H\x1b]8;;https://github.com/octo/repo/pull/8\x07PR #8\x1b]8;;\x07",
        );

        let seen = linked(&seen);
        assert!(
            seen.contains(
                &"https://github.com/an-organisation/a-long-repository-name/pull/12".into()
            ),
            "{seen:?}"
        );
        assert!(
            seen.contains(&"https://github.com/octo/repo/pull/8".into()),
            "{seen:?}"
        );
    }

    #[gpui_kit::test]
    async fn a_link_scrolled_away_within_one_read_is_still_sighted(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_sightings(&view, window);
        start_and_wait(&view, window, "gh pr create --fill && make");

        let noise = "building\r\n".repeat(200);
        show(
            &view,
            window,
            &format!("https://github.com/octo/repo/pull/7\r\n{noise}"),
        );

        assert_eq!(linked(&seen), ["https://github.com/octo/repo/pull/7"]);
    }

    #[gpui_kit::test]
    async fn a_link_scrolled_away_is_sighted_when_the_scrollback_is_full(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_sightings(&view, window);
        start_and_wait(&view, window, "make && gh pr create --fill");
        show(&view, window, &"building\r\n".repeat(6000));

        let noise = "testing\r\n".repeat(200);
        show(
            &view,
            window,
            &format!("https://github.com/octo/repo/pull/7\r\n{noise}"),
        );

        assert_eq!(linked(&seen), ["https://github.com/octo/repo/pull/7"]);
    }

    #[gpui_kit::test]
    async fn a_remote_session_sights_nothing(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_sightings(&view, window);
        start_and_wait(&view, window, "ssh user@prod");

        show(&view, window, "https://github.com/octo/repo/pull/7\r\n");

        assert!(seen.lock_recover().is_empty());
    }

    #[gpui_kit::test]
    async fn a_reporting_agents_turn_is_sighted_when_it_ends(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        let seen = recorded_sightings(&view, window);
        let before = SystemTime::now();
        start_and_wait(&view, window, "claude");

        feed(&view, window, &report("working"));
        feed(&view, window, &report("blocked"));
        assert!(
            seen.lock_recover().is_empty(),
            "waiting for input is not the end"
        );
        show(&view, window, "https://github.com/octo/repo/pull/7\r\n");
        feed(&view, window, &report("done"));

        let seen = seen.lock_recover().clone();
        let [
            PullRequestSighting::Link { since, .. },
            PullRequestSighting::TurnEnded { since: ended },
        ] = seen.as_slice()
        else {
            panic!("a link, then the end of the turn: {seen:?}");
        };
        assert_eq!(since, ended, "both count from the start of the turn");
        assert!(*since >= before);
    }

    #[test]
    fn ended_agent_banner_only_replaces_empty_output() {
        let agy = detect_cli_agent(Some("agy --dangerously-skip-permissions"));
        assert!(agy.is_some());
        // When the agent left no main-screen output, show the "session ended" line.
        assert_eq!(ended_agent_banner(agy, true, true, false), agy);
        // When the agent printed output (such as a resume command), keep the output visible.
        assert_eq!(ended_agent_banner(agy, true, true, true), None);
        // While running, no ended banner.
        assert_eq!(ended_agent_banner(agy, false, true, false), None);
    }

    #[test]
    fn detects_gh_pr_mutating_commands() {
        assert!(is_gh_pr_mutation("gh pr create --fill"));
        assert!(is_gh_pr_mutation("git push && gh pr create --base main"));
        assert!(is_gh_pr_mutation(
            "GH_HOST=github.com /opt/homebrew/bin/gh pr merge 42 --squash"
        ));
        assert!(is_gh_pr_mutation("gh pr close 10"));
        assert!(!is_gh_pr_mutation("gh pr list"));
        assert!(!is_gh_pr_mutation("gh pr view 42"));
        assert!(!is_gh_pr_mutation("echo gh pr create"));
    }

    fn attach_write_sink(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
    ) -> Arc<std::sync::Mutex<Vec<Vec<u8>>>> {
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&writes);
        view.update(window, |v, _| {
            v.set_pty_write_sink(move |bytes| {
                sink.lock_recover().push(bytes.to_vec());
            });
        });
        writes
    }

    fn attach_resize_sink(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
    ) -> Arc<std::sync::Mutex<Vec<(u16, u16)>>> {
        let resizes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&resizes);
        view.update(window, |v, _| {
            v.set_pty_resize_sink(move |rows, cols| {
                sink.lock_recover().push((rows, cols));
            });
        });
        resizes
    }

    #[gpui_kit::test]
    async fn ssh_interactive_command_enters_fullscreen_and_resizes_immediately(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let resizes = attach_resize_sink(&view, window);

        for cmd in [
            "ssh user@host",
            "ssh -p 2222 -i key prod",
            "ssh -t host tmux attach",
            "ssh -o RequestTTY=force host cmd",
            "mosh user@box",
            "slogin alice@bastion",
            "et dev@server",
        ] {
            view.update(window, |v, cx| start_block(v, cmd, cx));
            window.run_until_parked();
            view.read_with(window, |v, _| {
                assert!(v.is_fullscreen_viewport(), "expected fullscreen for {cmd}");
                assert!(v.ssh_session.is_some(), "expected ssh_session for {cmd}");
            });
            end_block(&view, window, cmd, 0);
        }

        resizes.lock_recover().clear();
        view.update(window, |v, cx| start_block(v, "ssh user@host", cx));
        window.run_until_parked();
        view.update(window, |v, cx| v.resize_pty(42, 120, cx));
        window.run_until_parked();

        assert!(resizes.lock_recover().contains(&(42, 120)));
        view.read_with(window, |v, _| {
            let (rows, cols) = v.fullscreen_parser.screen().size();
            assert_eq!((rows.get(), cols.get()), (42, 120));
        });
    }

    #[gpui_kit::test]
    async fn ssh_aliased_command_promoted_by_foreground_process_probe(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        view.update(window, |v, cx| start_block(v, "prod-box", cx));
        feed(&view, window, "Welcome to prod\r\n");

        view.read_with(window, |v, _| {
            assert!(!v.is_fullscreen_viewport());
            assert!(v.ssh_session.is_none());
        });

        view.update(window, |v, cx| {
            v.learn_foreground_programs("blk-prod-box", &["ssh".to_string()], cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert!(v.is_fullscreen_viewport());
            let ssh = v.ssh_session.as_ref().expect("promoted ssh session");
            assert_eq!(ssh.target, "prod-box");
            assert!(
                v.fullscreen_parser
                    .screen()
                    .contents()
                    .contains("Welcome to prod")
            );
        });
    }

    #[gpui_kit::test]
    async fn ssh_oneshot_commands_stay_inline_in_command_block(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        for cmd in [
            "ssh host 'ls -la'",
            "ssh -T host uptime",
            "ssh -N -L 8080:localhost:80 host",
            "ssh -G host",
            "ssh -V",
            "scp local.txt user@host:/tmp/",
            "rsync -avz src/ user@host:/dst/",
        ] {
            view.update(window, |v, cx| start_block(v, cmd, cx));
            window.run_until_parked();
            view.read_with(window, |v, _| {
                assert!(!v.is_fullscreen_viewport(), "expected inline for {cmd}");
                assert!(v.ssh_session.is_none(), "expected no ssh_session for {cmd}");
            });
            end_block(&view, window, cmd, 0);
        }
    }

    #[gpui_kit::test]
    async fn scp_foreground_process_with_ssh_child_stays_inline(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        view.update(window, |v, cx| start_block(v, "mycp", cx));
        feed(&view, window, "local.txt 100% 128KB\r\n");

        view.update(window, |v, cx| {
            v.learn_foreground_programs("blk-mycp", &["scp".to_string(), "ssh".to_string()], cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert!(!v.is_fullscreen_viewport());
            assert!(v.ssh_session.is_none());
        });
    }

    #[gpui_kit::test]
    async fn ssh_bar_displays_sanitized_target_and_title_and_toggles_inline_blocks(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        view.update(window, |v, cx| start_block(v, "ssh user@prod.example", cx));
        feed(&view, window, "\x1b]0;vim \u{202e}— remote\x07");

        view.read_with(window, |v, _| {
            let ssh = v.ssh_session.as_ref().expect("active ssh");
            assert_eq!(ssh.target, "user@prod.example");
            assert_eq!(ssh.title.as_deref(), Some("vim — remote"));
            assert!(v.is_fullscreen_viewport());
        });

        view.update(window, |v, cx| v.toggle_ssh_peek_blocks(cx));
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(v.ssh_session.is_some());
            assert!(!v.is_fullscreen_viewport());
        });

        view.update(window, |v, cx| v.toggle_ssh_peek_blocks(cx));
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(v.ssh_session.is_some());
            assert!(v.is_fullscreen_viewport());
        });
    }

    #[gpui_kit::test]
    async fn ctrl_l_sends_0x0c_to_pty_when_running_or_ssh_and_clears_blocks_when_idle(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        // Idle: Ctrl+L clears local blocks without writing to PTY.
        view.update(window, |v, cx| {
            start_block(v, "echo hi", cx);
        });
        end_block(&view, window, "echo hi", 0);
        view.read_with(window, |v, _| assert_eq!(v.blocks.len(), 1));

        view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
        window.simulate_keystrokes("ctrl-l");
        window.run_until_parked();

        view.read_with(window, |v, _| assert_eq!(v.blocks.len(), 0));
        assert!(writes.lock_recover().is_empty());

        // Normal running command: Ctrl+L sends 0x0c to PTY and keeps blocks.
        view.update(window, |v, cx| start_block(v, "cat", cx));
        view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
        window.simulate_keystrokes("ctrl-l");
        window.run_until_parked();

        view.read_with(window, |v, _| assert_eq!(v.blocks.len(), 1));
        assert_eq!(writes.lock_recover().as_slice(), &[vec![0x0c]]);
        end_block(&view, window, "cat", 0);
        writes.lock_recover().clear();

        // Full-screen SSH: Ctrl+L sends 0x0c to PTY and keeps blocks.
        view.update(window, |v, cx| start_block(v, "ssh prod", cx));
        view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
        window.simulate_keystrokes("ctrl-l");
        window.run_until_parked();

        view.read_with(window, |v, _| assert_eq!(v.blocks.len(), 2));
        assert_eq!(writes.lock_recover().as_slice(), &[vec![0x0c]]);
    }

    #[gpui_kit::test]
    async fn ssh_active_modes_read_from_fullscreen_parser_and_reset_on_clean_exit(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh user@prod", cx);
            v.focus_handle.focus(window, cx);
        });
        feed(&view, window, "\x1b[?2004h\x1b[?1h\x1b[?1000h\x1b[?1006h");

        view.read_with(window, |v, _| {
            assert!(v.active_bracketed_paste());
            assert!(v.active_application_cursor());
            assert_eq!(
                v.active_mouse_protocol(),
                (
                    vt100::MouseProtocolMode::PressRelease,
                    vt100::MouseProtocolEncoding::Sgr
                )
            );
        });

        // Simulate user interaction, then exit cleanly.
        window.simulate_keystrokes("a");
        window.run_until_parked();
        assert!(writes.lock_recover().iter().any(|b| b == b"a"));

        end_block(&view, window, "ssh user@prod", 0);
        window.run_until_parked();

        window.update(|window, cx| {
            let v = view.read(cx);
            assert!(!v.is_fullscreen_viewport());
            assert!(v.ssh_session.is_none());
            assert!(!v.active_bracketed_paste());
            assert!(!v.active_application_cursor());
            assert_eq!(v.active_mouse_protocol().0, vt100::MouseProtocolMode::None);
            assert!(!v.fullscreen_parser.screen().alternate_screen());
            assert!(v.composer.read(cx).focus_handle(cx).is_focused(window));
            let last = v.blocks.last().expect("ssh summary block");
            assert_eq!(last.ssh_ended_target.as_deref(), Some("user@prod"));
            assert!(!last.has_visible_output);
        });
    }

    #[gpui_kit::test]
    async fn ssh_quick_failure_preserves_visible_error_output_in_block(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        view.update(window, |v, cx| start_block(v, "ssh bad@host", cx));
        feed(
            &view,
            window,
            "ssh: connect to host bad port 22: Connection refused\r\n",
        );
        end_block(&view, window, "ssh bad@host", 255);
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert!(!v.is_fullscreen_viewport());
            assert!(v.ssh_session.is_none());
            let last = v.blocks.last().expect("failed ssh block");
            assert!(last.ssh_ended_target.is_none());
            assert!(last.has_visible_output);
            assert!(last.output.contains("Connection refused"));
        });
    }

    #[test]
    fn dec_1004_toggles_focus_reporting_in_query_handler() {
        let mut parser =
            vt100::Parser::new_with_callbacks(nz(24), nz(80), 0, TerminalQueryHandler::default());
        assert!(!parser.callbacks().focus_reporting);
        parser.process(b"\x1b[?1004h");
        assert!(parser.callbacks().focus_reporting);
        parser.process(b"\x1b[?1004l");
        assert!(!parser.callbacks().focus_reporting);
        parser.process(b"\x1b[?2026;1004h");
        assert!(parser.callbacks().focus_reporting);
        assert!(parser.callbacks().sync_output);
        parser.process(b"\x1b[?1004;2026l");
        assert!(!parser.callbacks().focus_reporting);
        assert!(!parser.callbacks().sync_output);
    }

    #[gpui_kit::test]
    async fn dec_1004_focus_reporting_writes_focus_events_until_disabled_or_command_ends(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        // Activate and render once so `track_focus` is mounted and `window.is_window_active()` is true.
        window.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.activate_window();
            window.render_frame(cx);
        });
        window.run_until_parked();

        // Start an interactive SSH command and enable DEC 1004 focus reporting.
        view.update(window, |v, cx| start_block(v, "ssh prod", cx));
        feed(&view, window, "\x1b[?1004h");
        writes.lock_recover().clear();

        // Focusing the terminal writes \x1b[I; blurring to composer writes \x1b[O.
        view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
        window.run_until_parked();
        view.update_in(window, |v, window, cx| v.focus_composer(window, cx));
        window.run_until_parked();
        view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
        window.run_until_parked();

        assert_eq!(
            *writes.lock_recover(),
            vec![b"\x1b[I".to_vec(), b"\x1b[O".to_vec(), b"\x1b[I".to_vec()]
        );

        // Disabling DEC 1004 stops focus reporting.
        writes.lock_recover().clear();
        feed(&view, window, "\x1b[?1004l");
        view.update_in(window, |v, window, cx| v.focus_composer(window, cx));
        window.run_until_parked();
        view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
        window.run_until_parked();
        assert!(writes.lock_recover().is_empty());

        // Re-enabling DEC 1004 and ending the command resets focus reporting.
        feed(&view, window, "\x1b[?1004h");
        end_block(&view, window, "ssh prod", 0);
        window.run_until_parked();
        writes.lock_recover().clear();

        view.update_in(window, |v, window, cx| v.focus_handle.focus(window, cx));
        window.run_until_parked();
        view.update_in(window, |v, window, cx| v.focus_composer(window, cx));
        window.run_until_parked();
        assert!(writes.lock_recover().is_empty());
    }

    #[gpui_kit::test]
    async fn ssh_fullscreen_cmd_click_opens_osc8_and_wrapped_http_links_and_rejects_unsafe_schemes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        struct RecordingSystem(Arc<std::sync::Mutex<Vec<String>>>);
        impl oxide_core::System for RecordingSystem {
            fn open_url(&self, url: &str) {
                self.0.lock_recover().push(url.to_string());
            }
        }

        let (view, window, _) = view_reporting_running(cx);
        let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
        let system = Arc::new(RecordingSystem(Arc::clone(&opened)));
        window.update(|_, cx| {
            CoreGlobal::read(cx).core.set_system(system);
        });

        view.update(window, |v, cx| start_block(v, "ssh user@prod", cx));
        window.run_until_parked();

        // Render once first so `fullscreen_parser` is sized to the test viewport width before we wrap a URL.
        let origin = window.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);
            window
                .find(("terminal-alt-container", 104u32))
                .bounds()
                .origin
        });

        // Feed an OSC 8 link, several disallowed OSC 8 links, and a soft-wrapped plain HTTPS URL.
        let cols = view.read_with(window, |v, _| v.fullscreen_parser.screen().size().1.get());
        let pad = "a".repeat(usize::from(cols).saturating_add(4));
        let wrapped_url = format!("https://example.com/{pad}");
        feed(
            &view,
            window,
            &format!(
                "\x1b]8;;https://oxide.dev/osc8\x07click here\x1b]8;;\x07\r\n\
                 \x1b]8;;javascript:alert(1)\x07bad js\x1b]8;;\x07 \
                 \x1b]8;;file:///etc/passwd\x07bad file\x1b]8;;\x07 \
                 \x1b]8;;ssh://user@host\x07bad ssh\x1b]8;;\x07\r\n\
                 {wrapped_url}\r\n"
            ),
        );
        window.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);
        });
        window.run_until_parked();
        let line_h = px(view.read_with(window, |v, cx| v.current_terminal_line_height(cx)));
        let cell_w = px(8.0);
        let mods = crate::terminal::grid_element::link_modifiers();

        let click_cell = |window: &mut gpui_kit::VisualTestContext, row: u32, col: u16| {
            let pt = point(
                origin.x + cell_w * f32::from(col) + px(2.0),
                origin.y + line_h * (row as f32) + px(6.0),
            );
            window.simulate_mouse_down(pt, MouseButton::Left, mods);
            window.simulate_mouse_up(pt, MouseButton::Left, mods);
            window.run_until_parked();
        };

        // Row 0, col 2: OSC 8 https:// link.
        click_cell(&mut *window, 0, 2);
        // Row 1: disallowed schemes (javascript:, file://, ssh://) are ignored.
        click_cell(&mut *window, 1, 2);
        click_cell(&mut *window, 1, 9);
        click_cell(&mut *window, 1, 18);
        // Row 3, col 2: continuation row of the soft-wrapped plain https:// URL.
        click_cell(&mut *window, 3, 2);

        assert_eq!(
            *opened.lock_recover(),
            vec!["https://oxide.dev/osc8".to_string(), wrapped_url,]
        );
    }

    #[gpui_kit::test]
    async fn ssh_plain_click_shows_link_hint_popover_and_escape_or_open_dismisses(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        struct RecordingSystem(Arc<std::sync::Mutex<Vec<String>>>);
        impl oxide_core::System for RecordingSystem {
            fn open_url(&self, url: &str) {
                self.0.lock_recover().push(url.to_string());
            }
        }

        let (view, window, _) = view_reporting_running(cx);
        let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
        let system = Arc::new(RecordingSystem(Arc::clone(&opened)));
        window.update(|_, cx| {
            CoreGlobal::read(cx).core.set_system(system);
        });

        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "ssh user@prod", cx);
        });
        window.run_until_parked();

        let origin = window.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);
            window
                .find(("terminal-alt-container", 104u32))
                .bounds()
                .origin
        });

        feed(
            &view,
            window,
            "PR: https://github.com/getoxide/oxide/pull/807\r\n",
        );
        window.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);
        });
        window.run_until_parked();

        let cell_w = px(8.0);
        let url_pt = point(origin.x + cell_w * 8.0 + px(2.0), origin.y + px(6.0));
        let drag_end = point(origin.x + cell_w * 14.0 + px(2.0), origin.y + px(6.0));

        // 1. Dragging across cells starting on a URL selects text without showing the hint popover.
        window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_move(drag_end, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_up(drag_end, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();
        assert!(
            view.read_with(window, |v, _| v.link_hint.is_none()),
            "dragging over a link must not open link hint popover"
        );
        assert!(opened.lock_recover().is_empty());

        // 2. Plain single click on the URL shows the hint popover without opening the browser.
        window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_up(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();
        assert!(opened.lock_recover().is_empty());
        let hint_url = view.read_with(window, |v, _| {
            v.link_hint.as_ref().map(|h| h.display.clone())
        });
        assert_eq!(
            hint_url.as_deref(),
            Some("https://github.com/getoxide/oxide/pull/807")
        );

        // 3. Escape dismisses the popover without opening the URL.
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        assert!(view.read_with(window, |v, _| v.link_hint.is_none()));
        assert!(opened.lock_recover().is_empty());

        // 4. Plain click again, then click the "Open" button inside the popover to open the URL.
        window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_up(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();
        window.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);
        });
        let open_center = window.update(|window, _| {
            use gpui_kit::test::TestWindowExt as _;
            window
                .find(("terminal-link-hint-open", 104u32))
                .bounds()
                .center()
        });
        window.simulate_mouse_down(open_center, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_up(open_center, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();

        assert!(view.read_with(window, |v, _| v.link_hint.is_none()));
        assert_eq!(
            *opened.lock_recover(),
            vec!["https://github.com/getoxide/oxide/pull/807".to_string()]
        );
    }

    #[gpui_kit::test]
    async fn mouse_reporting_hover_and_plain_click_shows_link_hint_without_forwarding_click(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "agy", cx);
        });
        window.run_until_parked();

        // Enable alt-screen + AnyMotion mouse reporting (as TUI apps like `agy` do).
        feed(
            &view,
            window,
            "\x1b[?1049h\x1b[?1003h\x1b[?1006hPR: https://github.com/getoxide/oxide/pull/810\r\n",
        );
        window.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);
        });
        window.run_until_parked();

        let origin = window.update(|window, _| {
            use gpui_kit::test::TestWindowExt as _;
            window
                .find(("terminal-alt-container", 104u32))
                .bounds()
                .origin
        });
        let cell_w = px(8.0);
        let non_link_pt = point(origin.x + px(2.0), origin.y + px(6.0));
        let url_pt = point(origin.x + cell_w * 8.0 + px(2.0), origin.y + px(6.0));

        // 1. Hovering onto a URL sets `link_hover_state` even while mouse reporting is active.
        window.simulate_mouse_move(url_pt, None, gpui_kit::Modifiers::none());
        window.run_until_parked();
        assert!(view.read_with(window, |v, _| v.link_hover_state.get()));

        // Moving off the URL clears `link_hover_state`.
        window.simulate_mouse_move(non_link_pt, None, gpui_kit::Modifiers::none());
        window.run_until_parked();
        assert!(!view.read_with(window, |v, _| v.link_hover_state.get()));

        // 2. Plain click on the URL opens the hint popover without forwarding a click to the PTY.
        window.simulate_mouse_move(url_pt, None, gpui_kit::Modifiers::none());
        window.simulate_mouse_down(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        assert!(
            view.read_with(window, |v, _| v.mouse_track.borrow().pressed.is_none()),
            "plain click on link must not record PTY mouse press"
        );
        window.simulate_mouse_up(url_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();

        let hint_url = view.read_with(window, |v, _| {
            v.link_hint.as_ref().map(|h| h.display.clone())
        });
        assert_eq!(
            hint_url.as_deref(),
            Some("https://github.com/getoxide/oxide/pull/810")
        );
    }

    #[gpui_kit::test]
    async fn local_block_resolves_local_files_for_cmd_click_and_ssh_ignores_them(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target_file = tmp.path().join("notes.md");
        std::fs::write(&target_file, "# hi").expect("write file");
        let canonical = dunce::canonicalize(&target_file).expect("canonicalize");

        let (view, window, _) = view_reporting_running(cx);
        view.update(window, |v, _| {
            v.shell_cwd = Some(tmp.path().to_string_lossy().into_owned());
        });

        let resolved_local =
            view.read_with(window, |v, _| v.resolve_local_path_candidate("notes.md"));
        assert_eq!(resolved_local.as_ref(), Some(&canonical));
        let rendered = canonical.to_string_lossy();
        assert!(!rendered.starts_with(r"\\?\") && !rendered.starts_with("//?/"));

        if cfg!(windows) {
            let forward_verbatim = format!("//?/{}", rendered.replace('\\', "/"));
            let resolved_verbatim = view.read_with(window, |v, _| {
                v.resolve_local_path_candidate(&forward_verbatim)
            });
            assert_eq!(resolved_verbatim.as_ref(), Some(&canonical));
        }

        view.update(window, |v, cx| start_block(v, "ssh prod.example", cx));
        let resolved_ssh =
            view.read_with(window, |v, _| v.resolve_local_path_candidate("notes.md"));
        assert_eq!(resolved_ssh, None);
    }

    #[gpui_kit::test]
    async fn idle_ssh_session_shows_sanitized_target_with_no_working_status(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, running_seen) = view_reporting_running(cx);
        let statuses = recorded_statuses(&view, window);

        start_and_wait(
            &view,
            window,
            "ssh -i ~/.ssh/id_ed25519 -p 2222 user@prod.example",
        );
        feed(&view, window, "user@prod:~$ ");

        let running = running_seen
            .lock_recover()
            .clone()
            .expect("running program for SSH");
        assert_eq!(running.command, "user@prod.example");
        assert!(running.agent.is_none());
        assert!(
            statuses.lock_recover().is_empty(),
            "idle SSH without OSC 7501 must not show Working"
        );
    }

    #[gpui_kit::test]
    async fn remote_agent_inside_ssh_updates_row_name_and_osc_7501_statuses(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, running_seen) = view_reporting_running(cx);
        let statuses = recorded_statuses(&view, window);

        start_and_wait(&view, window, "ssh user@prod");
        // Remote Claude Code sets window title and emits OSC 7501 reports.
        feed(&view, window, "\x1b]0;✳ Claude: Fix SSH links\x07");

        let running = running_seen
            .lock_recover()
            .clone()
            .expect("running program");
        assert_eq!(running.agent.map(|a| a.id), Some("claude"));
        assert_eq!(running.session.as_deref(), Some("Claude: Fix SSH links"));

        feed(&view, window, &report("working"));
        feed(&view, window, &report("blocked"));
        feed(&view, window, &report("done"));
        feed(&view, window, &report("working"));
        feed(&view, window, &report("error"));

        assert_eq!(
            *statuses.lock_recover(),
            [
                Some(TerminalStatus::Working),
                Some(TerminalStatus::NeedsInput),
                Some(TerminalStatus::Done),
                Some(TerminalStatus::Working),
                Some(TerminalStatus::Failed),
            ]
        );
    }

    struct FakeSshRunner {
        mode: FakeSshMode,
        seen_commands: Arc<std::sync::Mutex<Vec<String>>>,
        seen_max_bytes: Arc<std::sync::Mutex<Vec<u64>>>,
    }

    enum FakeSshMode {
        Complete(Vec<String>),
        Fail(String),
        WaitForCancel,
    }

    impl oxide_core::SshTransferRunner for FakeSshRunner {
        fn upload_files(
            &self,
            ssh_command: &str,
            items: &[SshUploadItem],
            max_bytes: u64,
            cancel: &SshUploadCancel,
            on_progress: &mut dyn FnMut(SshUploadProgress),
        ) -> oxide_core::Result<Vec<String>> {
            self.seen_commands
                .lock_recover()
                .push(ssh_command.to_string());
            self.seen_max_bytes.lock_recover().push(max_bytes);
            if oxide_core::parse_ssh_upload_target(ssh_command).is_err() {
                return Err(oxide_core::Error::Terminal(
                    "Cannot infer SSH target from this command.".into(),
                ));
            }
            on_progress(SshUploadProgress {
                file_index: 0,
                file_count: items.len(),
                file_name: items[0]
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string(),
                bytes_sent: 512,
                total_bytes: 1024,
            });
            match &self.mode {
                FakeSshMode::Complete(paths) => {
                    on_progress(SshUploadProgress {
                        file_index: items.len().saturating_sub(1),
                        file_count: items.len(),
                        file_name: items
                            .last()
                            .and_then(|i| i.path.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("file")
                            .to_string(),
                        bytes_sent: 1024,
                        total_bytes: 1024,
                    });
                    Ok(paths.clone())
                }
                FakeSshMode::Fail(msg) => Err(oxide_core::Error::Terminal(msg.clone())),
                FakeSshMode::WaitForCancel => {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !cancel.is_cancelled() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(oxide_core::Error::Terminal("SSH upload cancelled.".into()))
                }
            }
        }
    }

    #[gpui_kit::test]
    async fn ssh_clipboard_image_paste_streams_and_inserts_bracketed_remote_path(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);
        let seen_cmds = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_limits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let runner = Arc::new(FakeSshRunner {
            mode: FakeSshMode::Complete(vec![
                "/run/user/1000/oxide-drops-1000/oxide-1-shot.png".into(),
            ]),
            seen_commands: Arc::clone(&seen_cmds),
            seen_max_bytes: Arc::clone(&seen_limits),
        });
        window.update(|_, cx| {
            let core = &CoreGlobal::read(cx).core;
            core.set_ssh_transfer_runner(runner);
            core.set_terminal_settings(oxide_core::TerminalSettings {
                shell: oxide_core::ShellKind::Default,
                load_user_config: true,
                ssh_upload_max_mb: 12,
            })
            .unwrap();
        });

        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh user@prod", cx);
            v.focus_handle.focus(window, cx);
        });
        feed(&view, window, "\x1b[?2004h");

        let img = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3, 4]);
        window.write_to_clipboard(ClipboardItem::new_image(&img));
        view.update_in(window, |v, window, cx| {
            assert!(v.paste_from_clipboard(window, cx, false));
        });
        window.executor().advance_clock(Duration::from_millis(50));
        window.run_until_parked();

        assert_eq!(seen_cmds.lock_recover().as_slice(), &["ssh user@prod"]);
        assert_eq!(seen_limits.lock_recover().as_slice(), &[12 * 1024 * 1024]);
        let all_writes: Vec<u8> = writes.lock_recover().concat();
        assert_eq!(
            String::from_utf8_lossy(&all_writes),
            "\x1b[200~'/run/user/1000/oxide-drops-1000/oxide-1-shot.png' \x1b[201~"
        );
        view.read_with(window, |v, _| {
            assert!(v.ssh_upload.is_none());
            assert!(v.ssh_upload_error.is_none());
        });
    }

    #[gpui_kit::test]
    async fn ssh_multifile_drop_quotes_remote_paths_and_leaves_local_terminals_unchanged(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);
        let runner = Arc::new(FakeSshRunner {
            mode: FakeSshMode::Complete(vec![
                "/tmp/oxide-drops-1000/a.png".into(),
                "/tmp/oxide-drops-1000/b name.txt".into(),
            ]),
            seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
            seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
        });
        window.update(|_, cx| {
            CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
        });

        // 1. Local terminal: dropped paths insert local paths unchanged.
        view.update_in(window, |v, window, cx| {
            start_block(v, "cat", cx);
            v.insert_dropped_paths(&[PathBuf::from("/local/file.txt")], window, cx);
        });
        window.run_until_parked();
        let local_writes = String::from_utf8_lossy(&writes.lock_recover().concat()).to_string();
        assert!(local_writes.contains("/local/file.txt"));
        writes.lock_recover().clear();
        end_block(&view, window, "cat", 0);

        // 2. Active SSH terminal: dropped paths upload and insert POSIX-quoted remote paths.
        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh prod", cx);
            v.insert_dropped_paths(
                &[PathBuf::from("/local/a.png"), PathBuf::from("/local/b.txt")],
                window,
                cx,
            );
        });
        window.executor().advance_clock(Duration::from_millis(50));
        window.run_until_parked();

        let ssh_writes = String::from_utf8_lossy(&writes.lock_recover().concat()).to_string();
        assert_eq!(
            ssh_writes,
            "'/tmp/oxide-drops-1000/a.png' '/tmp/oxide-drops-1000/b name.txt' "
        );
    }

    /// A stand-in for an Issues or pull request row, beside the Terminal it is dropped on.
    struct LinkRowBesideTerminal {
        link: DraggedGithubLink,
        terminal: Entity<TerminalSessionView>,
    }

    impl Render for LinkRowBesideTerminal {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            h_flex()
                .size_full()
                .items_start()
                .child(
                    div()
                        .id("link-row")
                        .test_support()
                        .size(px(100.))
                        .flex_none()
                        .draggable_github_link(self.link.clone()),
                )
                .child(
                    div()
                        .id("terminal-host")
                        .test_support()
                        .flex_1()
                        .h_full()
                        .child(self.terminal.clone()),
                )
        }
    }

    fn drag_link_onto_terminal(
        view: &Entity<TerminalSessionView>,
        window: &mut gpui_kit::VisualTestContext,
        url: &str,
    ) {
        use gpui_kit::test::TestWindowExt as _;

        let link = DraggedGithubLink::issue(12, "Crash on start", url);
        let terminal = view.clone();
        window.update(|window, cx| {
            window.replace_root(cx, move |_, _| LinkRowBesideTerminal { link, terminal });
            window.drag_to("link-row", "terminal-host", cx);
        });
        window.run_until_parked();
    }

    #[gpui_kit::test]
    async fn dropping_a_github_link_on_a_running_program_pastes_the_url(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);
        view.update(window, |v, cx| start_block(v, "claude", cx));
        feed(&view, window, "\x1b[?2004h");

        drag_link_onto_terminal(&view, window, "https://github.com/o/r/issues/12");

        assert_eq!(
            String::from_utf8_lossy(&writes.lock_recover().concat()),
            "\x1b[200~https://github.com/o/r/issues/12 \x1b[201~"
        );
    }

    #[gpui_kit::test]
    async fn dropping_a_github_link_at_the_prompt_adds_it_to_the_command_line(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);
        view.update_in(window, |v, window, cx| {
            v.composer
                .update(cx, |input, cx| set_command_line(input, "open", window, cx));
        });

        drag_link_onto_terminal(&view, window, "https://github.com/o/r/pull/12");

        view.read_with(window, |v, cx| {
            assert_eq!(
                v.composer.read(cx).value().to_string(),
                "open https://github.com/o/r/pull/12 "
            );
        });
        assert!(writes.lock_recover().is_empty());
    }

    #[gpui_kit::test]
    async fn ssh_upload_cancel_aborts_with_zero_pty_bytes(cx: &mut gpui_kit::TestAppContext) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);
        let runner = Arc::new(FakeSshRunner {
            mode: FakeSshMode::WaitForCancel,
            seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
            seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
        });
        window.update(|_, cx| {
            CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
        });

        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh user@prod", cx);
            v.insert_dropped_paths(&[PathBuf::from("/local/big.bin")], window, cx);
            assert!(v.ssh_upload.is_some());
            v.cancel_ssh_upload(cx);
            assert!(v.ssh_upload.is_none());
        });
        window.run_until_parked();

        assert!(
            writes.lock_recover().is_empty(),
            "cancelled upload must write zero bytes to PTY"
        );
        view.read_with(window, |v, _| {
            assert!(v.ssh_upload.is_none());
            assert!(v.ssh_upload_error.is_none());
        });
    }

    #[gpui_kit::test]
    async fn ssh_upload_error_and_uninferable_target_show_dismissible_card_with_zero_pty_bytes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);
        let runner = Arc::new(FakeSshRunner {
            mode: FakeSshMode::Fail("Permission denied (publickey)".into()),
            seen_commands: Arc::new(std::sync::Mutex::new(Vec::new())),
            seen_max_bytes: Arc::new(std::sync::Mutex::new(Vec::new())),
        });
        window.update(|_, cx| {
            CoreGlobal::read(cx).core.set_ssh_transfer_runner(runner);
        });

        // 1. Runner failure shows dismissible error card and writes zero bytes.
        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh user@prod", cx);
            v.insert_dropped_paths(&[PathBuf::from("/local/shot.png")], window, cx);
        });
        window.executor().advance_clock(Duration::from_millis(50));
        window.run_until_parked();
        assert!(writes.lock_recover().is_empty());
        view.update(window, |v, cx| {
            assert!(
                v.ssh_upload_error
                    .as_deref()
                    .is_some_and(|e| e.contains("Permission denied"))
            );
            v.dismiss_ssh_upload_error(cx);
            assert!(v.ssh_upload_error.is_none());
        });
        end_block(&view, window, "ssh user@prod", 0);

        // 2. Opaque wrapper promoted via process probe fails honestly with zero PTY bytes.
        view.update_in(window, |v, window, cx| {
            start_block(v, "prod-box", cx);
            v.learn_foreground_programs("blk-prod-box", &["ssh".to_string()], cx);
            assert!(v.ssh_session.is_some());
            v.insert_dropped_paths(&[PathBuf::from("/local/shot.png")], window, cx);
        });
        window.executor().advance_clock(Duration::from_millis(50));
        window.run_until_parked();
        assert!(writes.lock_recover().is_empty());
        view.read_with(window, |v, _| {
            assert!(
                v.ssh_upload_error
                    .as_deref()
                    .is_some_and(|e| e.contains("Cannot infer SSH target"))
            );
        });
    }

    #[gpui_kit::test]
    async fn ssh_fullscreen_retains_10k_scrollback_and_scrolls_subpixel_with_jump_and_snap(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh user@prod", cx);
            v.focus_handle.focus(window, cx);
        });
        window.run_until_parked();

        // Feed > 10,000 lines to verify primary-screen scrollback retention.
        let mut bulk = String::with_capacity(10_500 * 12);
        for i in 0..10_500 {
            use std::fmt::Write as _;
            writeln!(bulk, "line-{i:05}\r").unwrap();
        }
        feed(&view, window, &bulk);

        view.read_with(window, |v, _| {
            assert!(
                v.fullscreen_parser.screen().scrollback_len() >= 10_000,
                "expected >= 10,000 scrollback lines, got {}",
                v.fullscreen_parser.screen().scrollback_len()
            );
            assert!(!v.is_fullscreen_scrolled_up());
        });

        // Sub-pixel trackpad scroll tracks 1:1 and exposes Jump to bottom.
        view.update(window, |v, cx| {
            v.scroll_fullscreen(
                TerminalGridScroll {
                    delta_px: 37.5,
                    line_height: 16.0,
                    is_pixels: true,
                    row: 0,
                    col: 0,
                },
                cx,
            );
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert!((v.fullscreen_scroll_offset_px - 37.5).abs() < 1e-4);
            assert!(v.is_fullscreen_scrolled_up());
        });

        // Clicking Jump to bottom returns to live bottom.
        view.update(window, |v, cx| v.snap_fullscreen_to_bottom(cx));
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
            assert!(!v.is_fullscreen_scrolled_up());
        });

        // Scroll up again, then type a keystroke -> snaps back to bottom and writes key to PTY.
        view.update(window, |v, cx| {
            v.scroll_fullscreen(
                TerminalGridScroll {
                    delta_px: 22.25,
                    line_height: 16.0,
                    is_pixels: true,
                    row: 0,
                    col: 0,
                },
                cx,
            );
        });
        window.run_until_parked();
        view.read_with(window, |v, _| assert!(v.is_fullscreen_scrolled_up()));

        window.simulate_keystrokes("a");
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
            assert!(!v.is_fullscreen_scrolled_up());
        });
        assert!(writes.lock_recover().iter().any(|b| b == b"a"));
    }

    #[gpui_kit::test]
    async fn ssh_nested_alternate_screen_preserves_scrollback_and_routes_mouse_and_wheel(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh user@prod", cx);
            v.focus_handle.focus(window, cx);
        });
        let mut primary = String::new();
        for i in 0..120 {
            use std::fmt::Write as _;
            writeln!(primary, "primary-{i:03}\r").unwrap();
        }
        feed(&view, window, &primary);

        let sb_before =
            view.read_with(window, |v, _| v.fullscreen_parser.screen().scrollback_len());
        assert!(sb_before >= 50);

        view.update(window, |v, cx| {
            v.scroll_fullscreen(
                TerminalGridScroll {
                    delta_px: 48.0,
                    line_height: 16.0,
                    is_pixels: true,
                    row: 0,
                    col: 0,
                },
                cx,
            );
        });
        window.run_until_parked();

        // Enter nested alternate-screen TUI (1049h): primary scrollback is hidden, wheel sends arrows.
        feed(&view, window, "\x1b[?1049hTUI-SCREEN\r\n");
        view.read_with(window, |v, _| {
            assert!(v.fullscreen_parser.screen().alternate_screen());
            assert!(!v.is_fullscreen_scrolled_up());
        });

        writes.lock_recover().clear();
        view.update(window, |v, cx| {
            v.scroll_fullscreen(
                TerminalGridScroll {
                    delta_px: 32.0,
                    line_height: 16.0,
                    is_pixels: false,
                    row: 2,
                    col: 3,
                },
                cx,
            );
        });
        window.run_until_parked();
        assert_eq!(
            writes.lock_recover().as_slice(),
            &[b"\x1b[A\x1b[A".to_vec()]
        );

        // Enable SGR mouse reporting (AnyMotion 1003h + SGR 1006h): clicks, drags, and wheel forward.
        feed(&view, window, "\x1b[?1003h\x1b[?1006h");
        writes.lock_recover().clear();
        view.update_in(window, |v, window, cx| {
            v.handle_mouse_event(
                TerminalMouseKind::Down(MouseButton::Left),
                4,
                9,
                gpui_kit::Modifiers::default(),
                window,
                cx,
            );
            v.handle_mouse_event(
                TerminalMouseKind::Move(Some(MouseButton::Left)),
                5,
                10,
                gpui_kit::Modifiers::default(),
                window,
                cx,
            );
            v.handle_mouse_event(
                TerminalMouseKind::Up(MouseButton::Left),
                5,
                10,
                gpui_kit::Modifiers::default(),
                window,
                cx,
            );
            v.scroll_fullscreen(
                TerminalGridScroll {
                    delta_px: 16.0,
                    line_height: 16.0,
                    is_pixels: false,
                    row: 5,
                    col: 10,
                },
                cx,
            );
        });
        window.run_until_parked();
        assert_eq!(
            writes.lock_recover().as_slice(),
            &[
                b"\x1b[<0;10;5M".to_vec(),
                b"\x1b[<32;11;6M".to_vec(),
                b"\x1b[<0;11;6m".to_vec(),
                b"\x1b[<64;11;6M".to_vec(),
            ]
        );

        // Exit nested alternate-screen TUI (1049l): stays in full-screen SSH and restores scrollback.
        feed(&view, window, "\x1b[?1003l\x1b[?1006l\x1b[?1049l");
        view.read_with(window, |v, _| {
            assert!(!v.fullscreen_parser.screen().alternate_screen());
            assert!(v.is_fullscreen_viewport());
            assert!(v.ssh_session.is_some());
            assert_eq!(v.fullscreen_parser.screen().scrollback_len(), sb_before);
            assert!(
                v.fullscreen_parser
                    .screen()
                    .contents()
                    .contains("primary-079")
            );
        });
    }

    #[gpui_kit::test]
    async fn keyboard_scroll_jumps_ease_and_cancel_on_reversal_or_typing_in_both_modes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let _writes = attach_write_sink(&view, window);

        // 1. Full-screen SSH mode: Shift+PageUp / Shift+PageDown / Shift+Home / Shift+End.
        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh user@prod", cx);
            v.focus_handle.focus(window, cx);
        });
        let mut bulk = String::new();
        for i in 0..200 {
            use std::fmt::Write as _;
            writeln!(bulk, "row-{i:03}\r").unwrap();
        }
        feed(&view, window, &bulk);

        window.simulate_keystrokes("shift-pageup");
        view.read_with(window, |v, _| {
            assert!(!v.fullscreen_scroll_ease.is_idle());
        });
        for _ in 0..4 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|w, cx| {
                w.simulate_next_frame(cx);
            });
            window.run_until_parked();
        }
        view.read_with(window, |v, _| {
            assert!(v.fullscreen_scroll_offset_px > 0.0);
        });

        // Direction reversal cancels prior ease and scrolls back down.
        let before_rev = view.read_with(window, |v, _| v.fullscreen_scroll_offset_px);
        window.simulate_keystrokes("shift-pagedown");
        for _ in 0..4 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|w, cx| {
                w.simulate_next_frame(cx);
            });
            window.run_until_parked();
        }
        view.read_with(window, |v, _| {
            assert!(v.fullscreen_scroll_offset_px < before_rev);
        });

        // Shift+Home eases to top, typing cancels and snaps to live bottom.
        window.simulate_keystrokes("shift-home");
        view.read_with(window, |v, _| {
            assert!(!v.fullscreen_scroll_ease.is_idle());
        });
        window.simulate_keystrokes("x");
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(v.fullscreen_scroll_ease.is_idle());
            assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
        });

        // 2. Normal inline mode: Shift+PageUp eases inline_scroll_ease and cancels on typing.
        end_block(&view, window, "ssh user@prod", 0);
        window.run_until_parked();
        for i in 0..40 {
            let cmd = format!("echo {i}");
            view.update(window, |v, cx| start_block(v, &cmd, cx));
            feed(&view, window, &format!("output-{i}\r\noutput-{i}-b\r\n"));
            end_block(&view, window, &cmd, 0);
        }
        window.run_until_parked();

        view.update_in(window, |v, window, cx| {
            v.scroll_handle.scroll_to_bottom();
            v.focus_handle.focus(window, cx);
        });
        window.run_until_parked();

        window.simulate_keystrokes("shift-pageup");
        view.read_with(window, |v, _| {
            assert!(!v.inline_scroll_ease.is_idle());
        });
        window.simulate_keystrokes("z");
        window.run_until_parked();
        view.read_with(window, |v, _| {
            assert!(v.inline_scroll_ease.is_idle());
        });
    }

    #[gpui_kit::test]
    async fn fullscreen_ssh_scrollback_drag_selection_and_copy_at_fractional_offset(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);

        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "ssh prod.example.com", cx);
        });
        let mut out = String::new();
        for i in 0..80 {
            out.push_str(&format!("ssh-row-{i:02} payload\r\n"));
        }
        feed(&view, window, &out);

        let (line_h, sb_len) = view.read_with(window, |v, cx| {
            assert!(v.is_fullscreen_viewport());
            assert!(!v.fullscreen_parser.screen().alternate_screen());
            (
                v.current_terminal_line_height(cx),
                v.fullscreen_parser.screen().scrollback_len(),
            )
        });
        assert!(sb_len > 10);

        // Scroll up to a fractional sub-pixel offset (3.5 lines above bottom).
        view.update(window, |v, cx| {
            v.fullscreen_scroll_offset_px = line_h * 3.5;
            cx.notify();
        });
        window.run_until_parked();

        // Drag-select across the visible top scrollback row.
        let start_pt = point(px(2.), px(8.));
        let end_pt = point(px(160.), px(8.));
        window.simulate_mouse_down(start_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_move(end_pt, Some(MouseButton::Left), gpui_kit::Modifiers::none());
        window.simulate_mouse_up(end_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();

        let sel = view.read_with(window, |v, _| v.fullscreen_selection);
        assert!(
            sel.is_some(),
            "drag in scrolled SSH viewport should set selection"
        );
        let (start_cell, _) = sel.unwrap();
        assert!(
            (start_cell.0 as usize) < sb_len,
            "selection row {} should be in scrollback (< {})",
            start_cell.0,
            sb_len
        );

        // Copy with Ctrl+Shift+C.
        window.simulate_keystrokes("ctrl-shift-c");
        window.run_until_parked();

        let copied = cx
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap_or_default();
        assert!(
            copied.contains("ssh-row-"),
            "copied text from scrolled-back SSH viewport should contain row text, got {copied:?}"
        );
    }

    #[gpui_kit::test]
    async fn double_and_triple_click_select_word_and_line_in_fullscreen_and_block_grids(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);

        // 1. Full-screen SSH grid: double-click selects word, triple-click selects full line.
        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "ssh prod.example.com", cx);
        });
        feed(
            &view,
            window,
            "commit a1b2c3d /var/log/syslog 192.168.1.10\r\n",
        );

        // Double-click inside `a1b2c3d` on row 0.
        let sha_pt = point(px(72.), px(8.));
        window.simulate_event(MouseDownEvent {
            position: sha_pt,
            modifiers: gpui_kit::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        window.simulate_mouse_up(sha_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();

        window.simulate_keystrokes("ctrl-shift-c");
        window.run_until_parked();
        let word = window
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap_or_default();
        assert_eq!(word, "a1b2c3d");

        // Triple-click on row 0 selects the full logical line.
        window.simulate_event(MouseDownEvent {
            position: sha_pt,
            modifiers: gpui_kit::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 3,
            first_mouse: false,
        });
        window.simulate_mouse_up(sha_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();

        window.simulate_keystrokes("ctrl-shift-c");
        window.run_until_parked();
        let line = window
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap_or_default();
        assert_eq!(line, "commit a1b2c3d /var/log/syslog 192.168.1.10");

        // 2. Inline Command block grid: double-click and triple-click also work.
        end_block(&view, window, "ssh prod.example.com", 0);
        view.update(window, |v, cx| start_block(v, "echo test", cx));
        feed(&view, window, "hello_world 10.0.0.1\r\n");
        end_block(&view, window, "echo test", 0);
        window.run_until_parked();

        let block_sel = view.update(window, |v, _| {
            use crate::terminal::grid_element::{logical_line_selection_at, word_selection_at};
            let block = v.blocks.last_mut().expect("block");
            let mut screen = block
                .screen_cache
                .as_ref()
                .expect("compacted block screen_cache")
                .borrow()
                .clone();
            let word_sel = word_selection_at(&mut screen, 0, 14).expect("block word");
            let word_txt = selected_text(&mut screen, word_sel);
            let line_sel = logical_line_selection_at(&mut screen, 0).expect("block line");
            let line_txt = selected_text(&mut screen, line_sel);
            (word_txt, line_txt)
        });
        assert_eq!(block_sel.0, "10.0.0.1");
        assert_eq!(block_sel.1, "hello_world 10.0.0.1");
    }

    #[gpui_kit::test]
    async fn shift_bypass_mouse_reporting_and_fullscreen_context_menu_actions(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "ssh prod.example.com", cx);
        });
        let mut out = String::new();
        for i in 0..40 {
            out.push_str(&format!("mouse-row-{i:02} content\r\n"));
        }
        // Enable SGR mouse reporting (1003 + 1006).
        out.push_str("\x1b[?1003h\x1b[?1006h");
        feed(&view, window, &out);

        // Shift+Click & Shift+Drag bypasses remote mouse reporting and selects locally.
        let p1 = point(px(12.), px(8.));
        let p2 = point(px(120.), px(8.));
        window.simulate_mouse_down(p1, MouseButton::Left, gpui_kit::Modifiers::shift());
        window.simulate_mouse_move(p2, Some(MouseButton::Left), gpui_kit::Modifiers::shift());
        window.simulate_mouse_up(p2, MouseButton::Left, gpui_kit::Modifiers::shift());
        window.run_until_parked();

        assert!(
            oxide_core::LockExt::lock_recover(&*writes).is_empty(),
            "Shift+Click/Drag must not forward mouse events to PTY"
        );
        assert!(
            view.read_with(window, |v, _| v.fullscreen_selection.is_some()),
            "Shift+Drag should set local fullscreen_selection"
        );

        // Shift+Right-Click does not forward to PTY (opens Oxide's context menu instead).
        window.simulate_mouse_down(p1, MouseButton::Right, gpui_kit::Modifiers::shift());
        window.simulate_mouse_up(p1, MouseButton::Right, gpui_kit::Modifiers::shift());
        window.run_until_parked();
        assert!(
            oxide_core::LockExt::lock_recover(&*writes).is_empty(),
            "Shift+Right-Click must not forward mouse events to PTY"
        );

        // Context menu actions: Jump to bottom & Clear scrollback.
        view.update(window, |v, cx| {
            v.fullscreen_scroll_offset_px = 40.0;
            v.snap_fullscreen_to_bottom(cx);
            assert_eq!(v.fullscreen_scroll_offset_px, 0.0);

            v.fullscreen_scroll_offset_px = 40.0;
            v.clear_fullscreen_scrollback(cx);
            assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
            assert_eq!(v.fullscreen_parser.screen().scrollback_len(), 0);
            assert!(v.fullscreen_selection.is_none());
        });
    }

    #[gpui_kit::test]
    async fn paste_shortcuts_middle_click_bracketed_normalization_and_chunking(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        // Unit check: line ending normalization & ESC/C1 stripping.
        assert_eq!(encode_pty_paste("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(
            encode_pty_paste("a\x1b[201~\u{0085}\u{009b}b\r\nc", true),
            b"\x1b[200~a[201~b\rc\x1b[201~"
        );

        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "ssh prod.example.com", cx);
        });
        // Enable bracketed paste on primary-screen SSH parser.
        feed(&view, window, "\x1b[?2004hready\r\n");

        // 1. Shift+Insert pastes with bracketed markers & normalized line endings.
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("line1\r\nline2".into()));
        });
        window.simulate_keystrokes("shift-insert");
        window.run_until_parked();
        {
            let guard = oxide_core::LockExt::lock_recover(&*writes);
            assert_eq!(
                guard.concat(),
                b"\x1b[200~line1\rline2\x1b[201~",
                "Shift+Insert should paste with bracketed markers"
            );
        }

        // 2. Middle-click pastes when mouse reporting is off.
        oxide_core::LockExt::lock_recover(&*writes).clear();
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("mid".into()));
        });
        let pt = point(px(40.), px(40.));
        window.simulate_mouse_down(pt, MouseButton::Middle, gpui_kit::Modifiers::none());
        window.simulate_mouse_up(pt, MouseButton::Middle, gpui_kit::Modifiers::none());
        window.run_until_parked();
        {
            let guard = oxide_core::LockExt::lock_recover(&*writes);
            assert_eq!(guard.concat(), b"\x1b[200~mid\x1b[201~");
        }

        // 3. Large paste (> 4 KiB) is chunked into bounded <= 4096-byte chunks in FIFO order.
        oxide_core::LockExt::lock_recover(&*writes).clear();
        let large = "X".repeat(10_000);
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(large.clone()));
        });
        window.simulate_keystrokes("ctrl-shift-v");
        window.run_until_parked();
        {
            let guard = oxide_core::LockExt::lock_recover(&*writes);
            assert!(
                guard.len() >= 3,
                "10 KiB paste should be split into >= 3 chunks, got {}",
                guard.len()
            );
            assert!(
                guard.iter().all(|c| c.len() <= PTY_PASTE_CHUNK_BYTES),
                "every chunk must be <= {PTY_PASTE_CHUNK_BYTES} bytes"
            );
            let expected = encode_pty_paste(&large, true);
            assert_eq!(guard.concat(), expected);
        }
    }

    #[gpui_kit::test]
    async fn osc52_write_only_updates_clipboard_and_rejects_reads_and_oversized(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use base64::Engine as _;

        // Unit checks on decode_osc52_clipboard:
        assert_eq!(
            decode_osc52_clipboard(b"SGVsbG8=").as_deref(),
            Some("Hello")
        );
        assert_eq!(decode_osc52_clipboard(b"SGVsbG8").as_deref(), Some("Hello"));
        assert_eq!(decode_osc52_clipboard(b"!!!invalid!!!"), None);
        // Invalid UTF-8 (`0xff, 0xfe`) -> `/+4=`
        assert_eq!(decode_osc52_clipboard(b"/+4="), None);
        // Oversized (> 1 MiB decoded) is rejected.
        let over = vec![b'A'; OSC52_MAX_DECODED_BYTES + 1];
        let over_b64 = base64::engine::general_purpose::STANDARD.encode(&over);
        assert_eq!(decode_osc52_clipboard(over_b64.as_bytes()), None);

        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update(window, |v, cx| start_block(v, "ssh prod.example.com", cx));

        // 1. BEL-terminated OSC 52 write updates local OS clipboard.
        feed(&view, window, "\x1b]52;c;dG11eC1jb3B5\x07");
        let clip_bel = window
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap_or_default();
        assert_eq!(clip_bel, "tmux-copy");

        // 2. ST-terminated OSC 52 write updates local OS clipboard.
        feed(&view, window, "\x1b]52;p;bmVvdmltLXN0\x1b\\");
        let clip_st = window
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap_or_default();
        assert_eq!(clip_st, "neovim-st");

        // 3. OSC 52 read queries (`?`) are unconditionally rejected with 0 bytes written to PTY.
        feed(&view, window, "\x1b]52;c;?\x07\x1b]52;;?\x1b\\");
        assert!(
            oxide_core::LockExt::lock_recover(&*writes).is_empty(),
            "OSC 52 read queries must write zero bytes back to PTY"
        );
        // Clipboard remains unchanged after read queries or oversized payloads.
        let over_seq = format!("\x1b]52;c;{over_b64}\x07");
        feed(&view, window, &over_seq);
        let clip_after = cx
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .unwrap_or_default();
        assert_eq!(clip_after, "neovim-st");
    }

    #[gpui_kit::test]
    async fn ssh_session_supports_kitty_keyboard_disambiguate_and_resets_on_exit(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        if cfg!(windows) {
            return;
        }
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            start_block(v, "ssh prod.example.com", cx);
            v.focus_handle.focus(window, cx);
        });

        // Program queries Kitty keyboard support and DA1.
        feed(&view, window, "\x1b[?u\x1b[c");
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\x1b[?0u\x1b[?62;22c"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        // Program enables Kitty disambiguate mode (e.g. Antigravity CLI `>5u` + `?u`).
        feed(
            &view,
            window,
            "\x1b[?2026$p\x1b[?2027$p\x1b]7501;?\x07\x1b[?25l\x1b[?5W\x1b[?2004h\x1b[>4;2m\x1b[>5u\x1b[?u",
        );
        assert!(
            oxide_core::LockExt::lock_recover(&*writes)
                .concat()
                .ends_with(b"\x1b[?1u")
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();
        window.simulate_keystrokes("escape shift-enter shift-tab ctrl-c");
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\x1b[27u\x1b[13;2u\x1b[9;2u\x1b[99;5u"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        // Program pops Kitty mode -> Escape returns to legacy 0x1b.
        feed(&view, window, "\x1b[<u");
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            vec![0x1b]
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        // Alt-screen exit without popping clears the alt stack and restores legacy Escape.
        feed(&view, window, "\x1b[?1049h\x1b[>1u");
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\x1b[27u"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        feed(&view, window, "\x1b[?1049l");
        window.simulate_keystrokes("escape");
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            vec![0x1b]
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        // `leave_fullscreen` clears any active main-screen Kitty stack as well.
        feed(&view, window, "\x1b[>1u");
        view.update(window, |v, _| {
            assert_eq!(v.active_kitty_keyboard_flags(), KITTY_DISAMBIGUATE);
            v.leave_fullscreen();
            assert_eq!(v.active_kitty_keyboard_flags(), 0);
        });
    }

    #[gpui_kit::test]
    async fn windows_conpty_ignores_kitty_keyboard_protocol_and_sends_legacy_ctrl_c(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        if !cfg!(windows) {
            return;
        }
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            start_block(v, "agy", cx);
            v.focus_handle.focus(window, cx);
        });

        // Program queries Kitty keyboard support and tries to enable disambiguate mode.
        // Windows ConPTY does not forward Kitty `CSI u` sequences, so Oxide must not advertise it
        // or switch Ctrl+C / Escape away from legacy bytes.
        feed(&view, window, "\x1b[?u\x1b[>1u\x1b[c");
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\x1b[?62;22c"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        window.simulate_keystrokes("escape shift-enter shift-tab ctrl-c");
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\x1b\x1b\r\x1b[Z\x03"
        );
    }

    #[test]
    fn clipboard_text_only_accepts_plain_text_and_rejects_images_paths_and_empty() {
        assert_eq!(
            clipboard_text_only(&ClipboardItem::new_string("hello".into())).as_deref(),
            Some("hello")
        );
        assert_eq!(
            clipboard_text_only(&ClipboardItem::new_string(String::new())),
            None
        );

        let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
        let mut image_entries: Vec<_> = ClipboardItem::new_string("shot.png".into())
            .into_entries()
            .collect();
        image_entries.push(ClipboardEntry::Image(png));
        assert_eq!(
            clipboard_text_only(&ClipboardItem {
                entries: image_entries,
            }),
            None
        );

        let mut path_entries: Vec<_> = ClipboardItem::new_string("file.txt".into())
            .into_entries()
            .collect();
        path_entries.push(ClipboardEntry::ExternalPaths(ExternalPaths(
            vec![PathBuf::from("/tmp/file.txt")].into(),
        )));
        assert_eq!(
            clipboard_text_only(&ClipboardItem {
                entries: path_entries,
            }),
            None
        );

        let key = |key: &str, control: bool, shift: bool, alt: bool, platform: bool| {
            gpui_kit::Keystroke {
                modifiers: gpui_kit::Modifiers {
                    control,
                    shift,
                    alt,
                    platform,
                    function: false,
                },
                key: key.into(),
                key_char: None,
            }
        };
        assert!(is_bare_ctrl_v(&key("v", true, false, false, false)));
        assert!(is_bare_ctrl_v(&key("V", true, false, false, false)));
        assert!(!is_bare_ctrl_v(&key("v", true, true, false, false)));
        assert!(!is_bare_ctrl_v(&key("v", true, false, true, false)));
        assert!(!is_bare_ctrl_v(&key("v", false, false, false, true)));
        assert!(!is_bare_ctrl_v(&key("v", false, false, false, false)));
    }

    #[gpui_kit::test]
    async fn windows_ctrl_v_pastes_text_only_clipboard_and_passes_non_text_to_pty(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "ssh prod.example.com", cx);
        });
        feed(&view, window, "\x1b[?2004hready\r\n");

        let bare_ctrl_v = gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                control: true,
                shift: false,
                alt: false,
                platform: false,
                function: false,
            },
            key: "v".into(),
            key_char: None,
        };

        // Text-only clipboard on Windows with active PTY pastes to PTY.
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("line1\r\nline2".into()));
        });
        let handled = view.update_in(window, |v, window, cx| {
            v.handle_windows_ctrl_v(true, &bare_ctrl_v, true, window, cx)
        });
        assert!(handled);
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\x1b[200~line1\rline2\x1b[201~"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        // Non-Windows ignores bare Ctrl+V so 0x16 goes to PTY.
        let handled_non_win = view.update_in(window, |v, window, cx| {
            v.handle_windows_ctrl_v(false, &bare_ctrl_v, true, window, cx)
        });
        assert!(!handled_non_win);
        assert!(oxide_core::LockExt::lock_recover(&*writes).is_empty());

        // Image + companion text on Windows is not text-only, so 0x16 passes to PTY.
        let png = Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
        let mut image_entries: Vec<_> = ClipboardItem::new_string("shot.png".into())
            .into_entries()
            .collect();
        image_entries.push(ClipboardEntry::Image(png));
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: image_entries,
            });
        });
        let handled_img = view.update_in(window, |v, window, cx| {
            v.handle_windows_ctrl_v(true, &bare_ctrl_v, true, window, cx)
        });
        assert!(!handled_img);
        assert!(oxide_core::LockExt::lock_recover(&*writes).is_empty());

        // Empty text clipboard does not intercept Ctrl+V.
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        });
        let handled_empty = view.update_in(window, |v, window, cx| {
            v.handle_windows_ctrl_v(true, &bare_ctrl_v, true, window, cx)
        });
        assert!(!handled_empty);
        assert!(oxide_core::LockExt::lock_recover(&*writes).is_empty());

        // When idle and composer is NOT focused, Windows Ctrl+V inserts into composer.
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("echo hi".into()));
        });
        let handled_idle_unfocused = view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            v.handle_windows_ctrl_v(true, &bare_ctrl_v, false, window, cx)
        });
        assert!(handled_idle_unfocused);
        view.update(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo hi");
        });

        // When idle and composer IS focused, returns false so Textarea handles InputPaste once.
        window.update(|_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(" more".into()));
        });
        let handled_idle_focused = view.update_in(window, |v, window, cx| {
            v.composer.read(cx).focus_handle(cx).focus(window, cx);
            v.handle_windows_ctrl_v(true, &bare_ctrl_v, false, window, cx)
        });
        assert!(!handled_idle_focused);
        view.update(window, |v, cx| {
            assert_eq!(v.composer.read(cx).value(), "echo hi");
        });
    }

    #[gpui_kit::test]
    async fn fullscreen_ssh_drag_selection_autoscrolls_at_top_and_bottom_edges(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);

        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "ssh prod.example.com", cx);
        });
        let mut out = String::new();
        for i in 0..80 {
            out.push_str(&format!("ssh-auto-{i:02} line\r\n"));
        }
        feed(&view, window, &out);
        window.run_until_parked();

        let (geom, sb_len) = view.read_with(window, |v, _| {
            assert!(v.is_fullscreen_viewport());
            assert_eq!(v.fullscreen_scroll_offset_px, 0.0);
            (
                v.drag_geometry.get(),
                v.fullscreen_parser.screen().scrollback_len(),
            )
        });
        assert!(sb_len > 10);
        let _ = geom;

        // Drag from middle of the viewport to the top edge; should autoscroll up into scrollback.
        let bounds = window.update(|window, _| window.bounds());
        let mid_pt = point(px(40.), bounds.size.height * 0.5);
        let top_edge_pt = point(px(40.), px(4.));
        window.simulate_mouse_down(mid_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_move(
            top_edge_pt,
            Some(MouseButton::Left),
            gpui_kit::Modifiers::none(),
        );
        for _ in 0..4 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|w, cx| {
                w.simulate_next_frame(cx);
            });
            window.run_until_parked();
        }
        window.simulate_mouse_up(top_edge_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();

        let (offset_after_up, sel_after_up) = view.read_with(window, |v, _| {
            (v.fullscreen_scroll_offset_px, v.fullscreen_selection)
        });
        assert!(
            offset_after_up > 0.0,
            "dragging to top edge should autoscroll up (offset={offset_after_up})"
        );
        let (anchor_row, end_row) = sel_after_up
            .map(|(a, b)| (a.0, b.0))
            .expect("autoscroll drag should set fullscreen_selection");
        assert!(
            end_row < anchor_row,
            "selection end row ({end_row}) should extend above anchor ({anchor_row})"
        );

        // Now drag from middle to the bottom edge; should autoscroll back down toward 0.0.
        let bottom_edge_pt = point(px(40.), bounds.size.height - px(4.));
        window.simulate_mouse_down(mid_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_move(
            bottom_edge_pt,
            Some(MouseButton::Left),
            gpui_kit::Modifiers::none(),
        );
        for _ in 0..3 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|w, cx| {
                w.simulate_next_frame(cx);
            });
            window.run_until_parked();
        }
        window.simulate_mouse_up(
            bottom_edge_pt,
            MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        window.run_until_parked();

        let (offset_after_down, sel_after_down) = view.read_with(window, |v, _| {
            (v.fullscreen_scroll_offset_px, v.fullscreen_selection)
        });
        assert!(
            offset_after_down < offset_after_up,
            "dragging to bottom edge should autoscroll down ({offset_after_down} < {offset_after_up})"
        );
        let (anchor_row_2, end_row_2) = sel_after_down
            .map(|(a, b)| (a.0, b.0))
            .expect("autoscroll drag down should set fullscreen_selection");
        assert!(
            end_row_2 > anchor_row_2,
            "selection end row ({end_row_2}) should extend below anchor ({anchor_row_2})"
        );
    }

    #[gpui_kit::test]
    async fn inline_block_drag_selection_autoscrolls_scroll_handle_at_edges(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);

        view.update_in(window, |v, window, cx| {
            v.focus_handle.focus(window, cx);
            start_block(v, "seq 1 80", cx);
        });
        let mut out = String::new();
        for i in 0..80 {
            out.push_str(&format!("inline-auto-{i:02}\r\n"));
        }
        feed(&view, window, &out);
        window.run_until_parked();

        let initial_y = view.read_with(window, |v, _| {
            assert!(!v.is_fullscreen_viewport());
            f32::from(v.scroll_handle.offset().y)
        });
        assert!(
            initial_y < -10.0,
            "inline block should be scrolled down initially (y={initial_y})"
        );

        let scroll_bounds = view.read_with(window, |v, _| v.scroll_handle.bounds());
        let mid_pt = point(
            scroll_bounds.origin.x + px(40.),
            scroll_bounds.origin.y + scroll_bounds.size.height * 0.5,
        );
        let top_edge_pt = point(
            scroll_bounds.origin.x + px(40.),
            scroll_bounds.origin.y + px(4.),
        );

        window.simulate_mouse_down(mid_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.simulate_mouse_move(
            top_edge_pt,
            Some(MouseButton::Left),
            gpui_kit::Modifiers::none(),
        );
        for _ in 0..4 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|w, cx| {
                w.simulate_next_frame(cx);
            });
            window.run_until_parked();
        }
        window.simulate_mouse_up(top_edge_pt, MouseButton::Left, gpui_kit::Modifiers::none());
        window.run_until_parked();

        let (after_up_y, block_sel) = view.read_with(window, |v, _| {
            (
                f32::from(v.scroll_handle.offset().y),
                v.blocks.last().and_then(|b| b.selection),
            )
        });
        assert!(
            after_up_y > initial_y,
            "dragging to top edge in inline block should scroll up ({after_up_y} > {initial_y})"
        );
        let (anchor_row, end_row) = block_sel
            .map(|(a, b)| (a.0, b.0))
            .expect("inline autoscroll drag should set block.selection");
        assert!(
            end_row < anchor_row,
            "inline selection end row ({end_row}) should extend above anchor ({anchor_row})"
        );
    }

    #[gpui_kit::test]
    async fn inline_scrollback_keys_work_when_composer_focused_and_typing_snaps_back(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);

        view.update_in(window, |v, _, cx| {
            start_block(v, "seq 1 80", cx);
        });
        let mut out = String::new();
        for i in 0..80 {
            out.push_str(&format!("inline-scroll-{i:02}\r\n"));
        }
        feed(&view, window, &out);
        view.update_in(window, |v, window, cx| {
            v.set_running(false, String::new(), cx);
            v.focus_for_input(window, cx);
        });
        window.run_until_parked();

        let (bottom_y, max_y) = view.update_in(window, |v, win, cx| {
            assert!(v.has_input_focus(win, cx));
            (
                f32::from(v.scroll_handle.offset().y),
                f32::from(v.scroll_handle.max_offset().y),
            )
        });
        assert!(bottom_y < -10.0 && max_y > 10.0);

        let advance_scroll = |window: &mut gpui_kit::VisualTestContext| {
            for _ in 0..30 {
                window.executor().advance_clock(Duration::from_millis(16));
                window.update(|w, cx| w.simulate_next_frame(cx));
                window.run_until_parked();
            }
        };

        window.simulate_keystrokes("shift-pageup");
        advance_scroll(window);
        let after_pageup = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
        assert!(
            after_pageup > bottom_y,
            "Shift+PageUp must scroll up ({after_pageup} > {bottom_y})"
        );

        window.simulate_keystrokes("shift-pagedown");
        advance_scroll(window);
        let after_pagedown = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
        assert!(
            after_pagedown < after_pageup,
            "Shift+PageDown must scroll down ({after_pagedown} < {after_pageup})"
        );

        window.simulate_keystrokes("shift-home");
        advance_scroll(window);
        let after_home = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
        assert!(
            after_home.abs() < 1.0,
            "Shift+Home must jump to top of scrollback (got {after_home})"
        );

        window.simulate_keystrokes("shift-end");
        advance_scroll(window);
        let after_end = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
        assert!(
            (after_end + max_y).abs() < 1.0,
            "Shift+End must jump to bottom (got {after_end}, max {max_y})"
        );

        // Scroll up again, then type in composer -> snaps back to bottom.
        window.simulate_keystrokes("shift-home");
        advance_scroll(window);
        window.simulate_input("echo hi");
        window.run_until_parked();
        let after_type = view.read_with(window, |v, _| f32::from(v.scroll_handle.offset().y));
        assert!(
            (after_type + max_y).abs() < 1.0,
            "typing at prompt must snap scrollback back to bottom (got {after_type}, max {max_y})"
        );
    }

    #[gpui_kit::test]
    async fn pty_terminal_priority_delivers_tab_escape_arrows_and_ctrl_letters(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            start_block(v, "cat", cx);
            v.focus_for_input(window, cx);
        });
        window.run_until_parked();

        window.simulate_keystrokes(
            "tab shift-tab escape up down left right ctrl-a ctrl-b ctrl-c ctrl-d",
        );
        window.run_until_parked();

        let captured: Vec<u8> = writes.lock_recover().concat();
        let expected: Vec<u8> = [
            b"\t".as_slice(),
            b"\x1b[Z".as_slice(),
            b"\x1b".as_slice(),
            b"\x1b[A".as_slice(),
            b"\x1b[B".as_slice(),
            b"\x1b[D".as_slice(),
            b"\x1b[C".as_slice(),
            &[0x01],
            &[0x02],
            &[0x03],
            &[0x04],
        ]
        .concat();
        assert_eq!(captured, expected);
    }

    #[gpui_kit::test]
    async fn terminal_priority_delivers_navigation_and_control_bytes_with_global_shortcuts_active(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);
        window.update(|_, cx| {
            crate::shortcuts::apply_keybindings_and_menus(cx);
        });
        let writes = attach_write_sink(&view, window);

        view.update_in(window, |v, window, cx| {
            start_block(v, "vim", cx);
            v.focus_handle.focus(window, cx);
        });
        window.run_until_parked();
        oxide_core::LockExt::lock_recover(&*writes).clear();

        // Tab, Shift+Tab, Escape, arrows, and bare Ctrl+<letter> reach the PTY directly.
        window.simulate_keystrokes("tab shift-tab escape up down left right ctrl-a ctrl-c ctrl-e");
        window.run_until_parked();
        assert_eq!(
            oxide_core::LockExt::lock_recover(&*writes).concat(),
            b"\t\x1b[Z\x1b\x1b[A\x1b[B\x1b[D\x1b[C\x01\x03\x05"
        );
        oxide_core::LockExt::lock_recover(&*writes).clear();

        // F6 / Shift+F6 / Mod+Shift+J / Mod+Shift+P do not leak bytes into the PTY.
        let mod_shift = if cfg!(target_os = "macos") {
            "cmd-shift"
        } else {
            "ctrl-shift"
        };
        window.simulate_keystrokes(&format!("f6 shift-f6 {mod_shift}-j {mod_shift}-p"));
        window.run_until_parked();
        assert!(
            oxide_core::LockExt::lock_recover(&*writes).is_empty(),
            "landmark navigation shortcuts must not write bytes to the PTY"
        );
    }

    #[gpui_kit::test]
    async fn running_inline_block_renders_without_cloning_scrollback(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);

        view.update(window, |v, cx| {
            start_block(v, "seq 1 5000", cx);
            let mut batch = String::new();
            for i in 1..=2500 {
                batch.push_str(&format!("line-{i:04}\r\n"));
            }
            v.process_pty_bytes(batch.as_bytes(), cx);
            assert!(v.active_token.is_some());
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            let block = &v.blocks[0];
            assert!(
                block.screen_cache.is_none(),
                "running inline blocks must read directly from the live parser without cloning scrollback"
            );
            assert!(!block.metrics_dirty, "render should clear metrics_dirty");
            assert!(block.has_visible_output);
            assert!(
                block.content_rows > 2000,
                "expected scrollback rows to be counted, got {}",
                block.content_rows
            );
        });

        view.update(window, |v, cx| {
            let token = v.active_token.clone().expect("active token");
            let end_marker = format!("\x1b]633;Oxide;{token};end;0;/tmp\x07");
            v.process_pty_bytes(end_marker.as_bytes(), cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            let block = &v.blocks[0];
            assert!(block.ended);
            assert!(
                block.screen_cache.is_some(),
                "finished block should populate compacted screen_cache"
            );
        });
    }

    #[gpui_kit::test]
    async fn inline_scroll_up_pauses_auto_follow_and_scrolling_to_bottom_resumes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, window, _) = view_reporting_running(cx);

        view.update(window, |v, cx| {
            start_block(v, "yes", cx);
            let mut batch = String::new();
            for i in 1..=200 {
                batch.push_str(&format!("line-{i:04}\r\n"));
            }
            v.process_pty_bytes(batch.as_bytes(), cx);
        });
        window.run_until_parked();

        let scroll_bounds = view.read_with(window, |v, _| {
            assert!(v.follows_output());
            v.scroll_handle.bounds()
        });
        let center = scroll_bounds.center();

        // Scroll up: auto-follow must stop immediately and stay paused across more output.
        window.simulate_event(ScrollEvent {
            position: center,
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(120.))),
            modifiers: gpui_kit::Modifiers::default(),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        window.run_until_parked();

        let paused_y = view.read_with(window, |v, _| {
            assert!(!v.follows_output(), "scrolling up must pause auto-follow");
            f32::from(v.scroll_handle.offset().y)
        });

        view.update(window, |v, cx| {
            v.process_pty_bytes(b"more-output-1\r\nmore-output-2\r\n", cx);
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert!(!v.follows_output());
            assert!(
                (f32::from(v.scroll_handle.offset().y) - paused_y).abs() < 1.0,
                "new output must not jump viewport while paused"
            );
        });

        // Scroll back to the bottom: auto-follow must resume.
        let max_y = view.read_with(window, |v, _| f32::from(v.scroll_handle.max_offset().y));
        window.simulate_event(ScrollEvent {
            position: center,
            delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-(max_y + 200.0)))),
            modifiers: gpui_kit::Modifiers::default(),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        window.run_until_parked();

        view.read_with(window, |v, _| {
            assert!(
                v.follows_output(),
                "scrolling back to the bottom must resume auto-follow"
            );
        });
    }
}
