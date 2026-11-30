//! Retained per-tab [`TerminalSessionView`] entity owning PTY streaming, Command blocks,
//! alternate-screen TUI mode, history/completion, branch chip, and drag-and-drop.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::separator::Separator;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::{
    App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, Window, div, img,
    prelude::FluentBuilder as _, px,
};
use oxide_core::{BranchChoice, TerminalBranch, TerminalPlace, diag};

use super::agent_icons::detect_cli_agent;
use super::block_parser::{BlockEvent, BlockParser, CommandHistory, history_matches};
use super::branch_chip::{
    BranchBadgeKind, BranchTone, branch_chip_view, checks_remote, choice_state,
};
use super::grid_element::{TerminalGridElement, selected_text};
use super::sidebar_entries::readable_path;
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, bridge_channel, run_core};
use crate::shortcuts::TERMINAL_CONTEXT;
use crate::storage::keys;
use crate::theme::OxideTheme;
use crate::workspace::session::{
    SESSION_BLOCKS, SESSION_OUTPUT, TerminalSession as PersistedTerminalSession,
    TerminalSessionBlock, restore_session_enabled,
};

const OUTPUT_LIMIT: usize = 256 * 1024;
const REMOTE_CHECK_INTERVAL: Duration = Duration::from_secs(300);
const RUNNING_INDICATOR_DELAY: Duration = Duration::from_millis(250);

type PlaceChangeCallback = Arc<dyn Fn(TerminalPlace, &mut App)>;
type RunningChangeCallback = Arc<dyn Fn(Option<String>, &mut App)>;
type ShellStartCallback = Arc<dyn Fn(u32, &mut App)>;

#[derive(Clone)]
pub struct CommandBlock {
    pub token: String,
    pub command: String,
    pub output: String,
    pub parser: Arc<std::sync::Mutex<vt100::Parser>>,
    pub exit_code: Option<i32>,
    pub started: bool,
    pub ended: bool,
    pub truncated: bool,
    pub restored: bool,
    pub at_ms: i64,
    pub completed_at_ms: i64,
    pub selection: Option<((u16, u16), (u16, u16))>,
}

fn nz(v: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(v.max(1)).unwrap_or(std::num::NonZeroU16::MIN)
}

impl CommandBlock {
    fn new(token: String, command: String, _rows: u16, cols: u16) -> Self {
        Self {
            token,
            command,
            output: String::new(),
            parser: Arc::new(std::sync::Mutex::new(vt100::Parser::new(
                nz(200),
                nz(cols),
                1000,
            ))),
            exit_code: None,
            started: false,
            ended: false,
            truncated: false,
            restored: false,
            at_ms: now_ms(),
            completed_at_ms: 0,
            selection: None,
        }
    }

    fn from_restored(block: TerminalSessionBlock, _rows: u16, cols: u16) -> Self {
        let mut parser = vt100::Parser::new(nz(200), nz(cols), 1000);
        parser.process(block.output.as_bytes());
        Self {
            token: format!("restored-{}", block.at),
            command: block.command,
            output: block.output,
            parser: Arc::new(std::sync::Mutex::new(parser)),
            exit_code: block.exit_code,
            started: true,
            ended: true,
            truncated: false,
            restored: true,
            at_ms: block.at,
            completed_at_ms: block.completed_at,
            selection: None,
        }
    }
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

/// Retained terminal view for one sidebar Terminal tab.
pub struct TerminalSessionView {
    tab_id: u32,
    project_id: Option<u32>,
    shell_id: Option<u32>,
    shell_name: String,
    cwd: String,
    shell_cwd: Option<String>,
    restore_cwd: Option<String>,
    blocks: Vec<CommandBlock>,
    history: Vec<CommandHistory>,
    history_open: bool,
    history_ix: usize,
    active_token: Option<String>,
    running: bool,
    show_running: bool,
    running_command: String,
    closed: bool,
    error: Option<String>,
    branch: Option<TerminalBranch>,
    branch_choices: Vec<BranchChoice>,
    branch_loading: bool,
    branch_error: Option<String>,
    branch_popover_open: bool,
    branch_filter: Entity<InputState>,
    fullscreen_parser: vt100::Parser,
    fullscreen_selection: Option<((u16, u16), (u16, u16))>,
    drag_anchor: Rc<Cell<Option<(u16, u16)>>>,
    scroll_handle: ScrollHandle,
    completion_matches: Vec<String>,
    pty_rows: u16,
    pty_cols: u16,
    block_parser: BlockParser,
    probe_buffer: String,
    composer: Entity<TextareaState>,
    focus_handle: FocusHandle,
    on_place_change: PlaceChangeCallback,
    on_running_change: RunningChangeCallback,
    on_shell_start: ShellStartCallback,
    _bridge_tasks: Vec<Task<()>>,
    _remote_task: Option<Task<()>>,
    _indicator_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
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
        let history = storage
            .read::<Vec<CommandHistory>>(&keys::terminal_history(&tab_key))
            .unwrap_or_default()
            .into_iter()
            .rev()
            .take(300)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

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
                .placeholder("")
        });
        let branch_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches…"));

        let _subscriptions = vec![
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
                        this.completion_matches.clear();
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe(&branch_filter, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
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
            shell_name: if cfg!(windows) {
                "PowerShell".to_string()
            } else {
                "Shell".to_string()
            },
            cwd: readable_path(initial_cwd),
            shell_cwd: restored_cwd.clone(),
            restore_cwd: restored_cwd,
            blocks,
            history,
            history_open: false,
            history_ix: 0,
            active_token: None,
            running: false,
            show_running: false,
            running_command: String::new(),
            closed: false,
            error: None,
            branch: None,
            branch_choices: Vec::new(),
            branch_loading: false,
            branch_error: None,
            branch_popover_open: false,
            branch_filter,
            fullscreen_parser: vt100::Parser::new(nz(pty_rows), nz(pty_cols), 1000),
            fullscreen_selection: None,
            drag_anchor: Rc::new(Cell::new(None)),
            scroll_handle: ScrollHandle::new(),
            completion_matches: Vec::new(),
            pty_rows,
            pty_cols,
            block_parser: BlockParser::default(),
            probe_buffer: String::new(),
            composer,
            focus_handle: cx.focus_handle(),
            on_place_change,
            on_running_change,
            on_shell_start,
            _bridge_tasks: Vec::new(),
            _remote_task: remote_task,
            _indicator_task: None,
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

    pub fn shell_id(&self) -> Option<u32> {
        self.shell_id
    }

    pub fn start_shell(&mut self, cx: &mut Context<Self>) {
        if let Some(old_id) = self.shell_id.take() {
            let core = Arc::clone(&CoreGlobal::read(cx).core);
            cx.background_executor()
                .spawn(async move {
                    diag::best_effort("close old terminal", core.close_terminal(old_id));
                })
                .detach();
        }
        self._bridge_tasks.clear();
        self.closed = false;
        self.error = None;
        self.running = false;
        self.show_running = false;
        self.active_token = None;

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
                    this.shell_id = Some(summary.id);
                    if !summary.shell.is_empty() {
                        this.shell_name = summary.shell;
                    }
                    (this.on_shell_start)(summary.id, cx);

                    if let Some(cwd) = this.restore_cwd.take() {
                        let line = change_directory_line(&cwd, cfg!(windows));
                        this.write_bytes(line.into_bytes(), cx);
                    }

                    let out_task = bridge_channel(out_rx, cx, |this, batches, cx| {
                        let mut combined = Vec::new();
                        for b in batches {
                            combined.extend_from_slice(&b);
                        }
                        this.process_pty_bytes(&combined, cx);
                    });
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
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn write_bytes(&self, bytes: Vec<u8>, cx: &App) {
        let Some(id) = self.shell_id else {
            return;
        };
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        cx.background_executor()
            .spawn(async move {
                diag::best_effort("write terminal", core.write_terminal(id, &bytes));
            })
            .detach();
    }

    fn process_pty_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.fullscreen_parser.process(bytes);
        let decoded = String::from_utf8_lossy(bytes);
        let events = self.block_parser.push(&decoded);

        for event in events {
            match event {
                BlockEvent::Output(text) => {
                    if cfg!(windows) && !self.running {
                        self.probe_buffer.push_str(&text);
                        while let Some(pos) = self.probe_buffer.find("\x1b[6n") {
                            self.write_bytes(b"\x1b[1;1R".to_vec(), cx);
                            self.probe_buffer = self.probe_buffer[pos + 4..].to_string();
                        }
                        if self.probe_buffer.len() > 16 {
                            let start = self.probe_buffer.len() - 16;
                            self.probe_buffer = self.probe_buffer[start..].to_string();
                        }
                    }

                    if let Some(token) = &self.active_token
                        && let Some(block) = self.blocks.iter_mut().find(|b| &b.token == token)
                        && block.started
                        && !block.ended
                    {
                        {
                            let mut parser = oxide_core::LockExt::lock_recover(&*block.parser);
                            parser.process(text.as_bytes());
                        }
                        block.output.push_str(&text);
                        if block.output.len() > OUTPUT_LIMIT {
                            let cut = block.output.len() - OUTPUT_LIMIT;
                            let safe = block.output.ceil_char_boundary(cut);
                            block.output.drain(..safe);
                            block.truncated = true;
                        }
                    }
                }
                BlockEvent::Start { token } => {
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
                        if let Some(block) = self.blocks.iter_mut().find(|b| b.token == token) {
                            block.ended = true;
                            block.exit_code = Some(exit_code);
                            block.completed_at_ms = now_ms();
                        }
                        if !cwd.is_empty() {
                            self.shell_cwd = Some(cwd.clone());
                            self.cwd = readable_path(&cwd);
                        }
                        if let Some(last) = self.history.last_mut() {
                            last.exit_code = Some(exit_code);
                        }
                        self.active_token = None;
                        self.set_running(false, String::new(), cx);
                        self.persist_terminal_state(cx);
                    }
                }
                BlockEvent::Closed => {
                    self.closed = true;
                    self.active_token = None;
                    self.set_running(false, String::new(), cx);
                    for b in &mut self.blocks {
                        if !b.ended {
                            b.ended = true;
                            b.completed_at_ms = now_ms();
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    fn set_running(&mut self, running: bool, command: String, cx: &mut Context<Self>) {
        self.running = running;
        self.running_command = command;
        self._indicator_task = None;
        if !running {
            self.show_running = false;
            (self.on_running_change)(None, cx);
            return;
        }
        let cmd_for_cb = self.running_command.clone();
        self._indicator_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(RUNNING_INDICATOR_DELAY)
                .await;
            let _updated = this.update(cx, |this, cx| {
                if this.running {
                    this.show_running = true;
                    (this.on_running_change)(Some(cmd_for_cb), cx);
                    cx.notify();
                }
            });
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
        let token = format!("blk-{}-{}", self.tab_id, now_ms());
        let command = raw_command.trim_end_matches('\n').to_string();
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
        self.history.push(CommandHistory {
            command: command.clone(),
            at: now_ms(),
            exit_code: None,
        });
        if self.history.len() > 300 {
            let excess = self.history.len() - 300;
            self.history.drain(..excess);
        }

        self.active_token = Some(token.clone());
        self.history_open = false;
        self.completion_matches.clear();
        self.set_running(true, command.clone(), cx);
        self.composer.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.focus_handle.focus(window, cx);
        self.scroll_handle.scroll_to_bottom();
        self.persist_terminal_state(cx);
        cx.notify();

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
        let Some(id) = self.shell_id else {
            return;
        };
        let line = self.composer.read(cx).value().to_string();
        let cursor = line.chars().count();
        let window_handle = window.window_handle();
        run_core(
            cx,
            move |core| core.complete_terminal(id, &line, cursor),
            move |this, result, cx| {
                let Ok(completion) = result else {
                    return;
                };
                if completion.matches.len() == 1 {
                    this.completion_matches.clear();
                    let match_item = &completion.matches[0];
                    let current = this.composer.read(cx).value().to_string();
                    let chars: Vec<char> = current.chars().collect();
                    let replace_from = completion.replacement_index.min(chars.len());
                    let replace_to =
                        (replace_from + completion.replacement_length).min(chars.len());
                    let prefix: String = chars[..replace_from].iter().collect();
                    let suffix: String = chars[replace_to..].iter().collect();
                    let next = format!("{prefix}{}{suffix}", match_item.text);
                    let _updated = window_handle.update(cx, |_, window, cx| {
                        this.composer.update(cx, |input, cx| {
                            input.set_value(next, window, cx);
                        });
                    });
                } else if !completion.matches.is_empty() {
                    this.completion_matches = completion
                        .matches
                        .iter()
                        .take(16)
                        .map(|m| m.text.clone())
                        .collect();
                    cx.notify();
                }
            },
        )
        .detach();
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
                }
                cx.notify();
            },
        )
        .detach();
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
        }
        storage.write(&keys::terminal_history(&key), &self.history);
    }

    fn on_drop_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let quoted: Vec<String> = paths
            .paths()
            .iter()
            .map(|p| quote_shell_path(p, cfg!(windows)))
            .collect();
        if quoted.is_empty() {
            return;
        }
        let text = quoted.join(" ");
        if self.running {
            self.write_bytes(text.into_bytes(), cx);
        } else {
            let current = self.composer.read(cx).value().to_string();
            let next = if current.is_empty() || current.ends_with(' ') {
                format!("{current}{text}")
            } else {
                format!("{current} {text}")
            };
            self.composer.update(cx, |input, cx| {
                input.set_value(next, window, cx);
            });
            self.focus_composer(window, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();

        if (m.platform || (m.control && m.shift))
            && !m.alt
            && key.eq_ignore_ascii_case("c")
            && self.copy_selection(cx)
        {
            cx.stop_propagation();
            return;
        }

        if (m.platform || (m.control && m.shift))
            && !m.alt
            && key.eq_ignore_ascii_case("v")
            && (self.running || self.fullscreen_parser.screen().alternate_screen())
        {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                self.write_bytes(text.into_bytes(), cx);
            }
            cx.stop_propagation();
            return;
        }

        // Terminal priority: Ctrl+C interrupts running program; bare Ctrl+<letter> & Escape go to PTY.
        if m.control
            && !m.platform
            && !m.alt
            && !m.shift
            && key.eq_ignore_ascii_case("c")
            && (self.running || self.fullscreen_parser.screen().alternate_screen())
        {
            self.interrupt(cx);
            cx.stop_propagation();
            return;
        }

        if m.control
            && !m.platform
            && !m.alt
            && !m.shift
            && key.eq_ignore_ascii_case("l")
            && !self.fullscreen_parser.screen().alternate_screen()
        {
            self.blocks.clear();
            self.persist_terminal_state(cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if m.control && !m.platform && !m.alt && !m.shift && key.eq_ignore_ascii_case("r") {
            self.history_open = !self.history_open;
            self.history_ix = 0;
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if (self.running || self.fullscreen_parser.screen().alternate_screen())
            && let Some(bytes) = translate_pty_key(event)
        {
            self.write_bytes(bytes, cx);
            cx.stop_propagation();
            return;
        }

        if key == "tab" && !m.control && !m.platform && !m.alt {
            self.request_tab_completion(window, cx);
            cx.stop_propagation();
            return;
        }

        if key == "right"
            && !m.control
            && !m.platform
            && !m.alt
            && let Some(suggestion) = self.inline_suggestion(cx)
        {
            self.composer.update(cx, |input, cx| {
                input.set_value(suggestion, window, cx);
            });
            cx.stop_propagation();
            return;
        }

        if key == "up" && !m.control && !m.platform && !m.alt && !self.history.is_empty() {
            self.history_open = true;
            let len = self.history.len();
            self.history_ix = (self.history_ix + 1).min(len);
            if let Some(item) = self.history.iter().rev().nth(self.history_ix - 1) {
                let cmd = item.command.clone();
                self.composer.update(cx, |input, cx| {
                    input.set_value(cmd, window, cx);
                });
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if key == "down" && !m.control && !m.platform && !m.alt && self.history_open {
            if self.history_ix > 1 {
                self.history_ix -= 1;
                if let Some(item) = self.history.iter().rev().nth(self.history_ix - 1) {
                    let cmd = item.command.clone();
                    self.composer.update(cx, |input, cx| {
                        input.set_value(cmd, window, cx);
                    });
                }
            } else {
                self.history_ix = 0;
                self.history_open = false;
                self.composer.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if key == "escape" && (self.history_open || !self.completion_matches.is_empty()) {
            self.history_open = false;
            self.completion_matches.clear();
            cx.notify();
            cx.stop_propagation();
        }
    }

    fn copy_selection(&self, cx: &mut App) -> bool {
        if self.fullscreen_parser.screen().alternate_screen() {
            if let Some(sel) = self.fullscreen_selection {
                let text = selected_text(self.fullscreen_parser.screen(), sel);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    return true;
                }
            }
            return false;
        }
        for block in &self.blocks {
            if let Some(sel) = block.selection {
                let guard = oxide_core::LockExt::lock_recover(&*block.parser);
                let text = selected_text(guard.screen(), sel);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    return true;
                }
            }
        }
        false
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = branch_chip_view(self.branch.as_ref());
        let agent = self
            .running
            .then(|| detect_cli_agent(Some(&self.running_command)))
            .flatten();
        let palette = OxideTheme::read(cx).palette;
        let view_entity = cx.entity();
        let choices = self.branch_choices.clone();
        let branch_loading = self.branch_loading;
        let branch_error = self.branch_error.clone();
        let current_branch = self.branch.clone();
        let is_running = self.running;
        let is_closed = self.closed;
        let filter_state = self.branch_filter.clone();
        let popover_open = self.branch_popover_open;

        h_flex()
            .w_full()
            .h_9()
            .px_4()
            .gap_2()
            .justify_between()
            .items_center()
            .bg(cx.theme().tab_bar)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .min_w_0()
                    .flex_1()
                    .child(if let Some(cli_agent) = agent {
                        img(cli_agent.asset_path)
                            .size_4()
                            .flex_shrink_0()
                            .into_any_element()
                    } else {
                        Icon::new(IconName::SquareTerminal)
                            .small()
                            .text_color(cx.theme().muted_foreground)
                            .into_any_element()
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().foreground)
                            .flex_shrink_0()
                            .child(self.shell_name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(palette.text_disabled)
                            .truncate()
                            .child(self.cwd.clone()),
                    )
                    .when_some(chip, |row, chip| {
                        let tone_color = match chip.state.tone {
                            BranchTone::Operation => palette.error,
                            BranchTone::Dirty => palette.warning,
                            BranchTone::Behind => palette.hint,
                            BranchTone::Ahead => palette.success,
                            BranchTone::Gone
                            | BranchTone::Remote
                            | BranchTone::Local
                            | BranchTone::Elsewhere => {
                                cx.theme().muted_foreground
                            }
                            BranchTone::Clean => cx.theme().foreground,
                        };
                        let is_gone = chip.state.tone == BranchTone::Gone;
                        let view_for_switch = view_entity.clone();
                        let view_for_toggle = view_entity.clone();
                        let trigger_disabled = is_running || is_closed;
                        row.child(
                            Popover::new("terminal-branch-popover")
                                .open(popover_open)
                                .on_open_change(move |open, _, cx| {
                                    view_for_toggle.update(cx, |this, cx| {
                                        this.branch_popover_open = *open;
                                        if *open {
                                            this.load_branches(cx);
                                        }
                                        cx.notify();
                                    });
                                })
                                .trigger(
                                    Button::new("terminal-branch-chip")
                                        .outline()
                                        .xsmall()
                                        .disabled(trigger_disabled)
                                        .border_color(tone_color.opacity(0.45))
                                        .tooltip(chip.summary)
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .child(
                                                    Icon::new(if chip.detached {
                                                        LucideIcon::GitCommitHorizontal
                                                    } else {
                                                        LucideIcon::GitBranch
                                                    })
                                                    .xsmall()
                                                    .text_color(tone_color),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .max_w(px(180.))
                                                        .text_color(
                                                            if chip.state.tone == BranchTone::Clean {
                                                                cx.theme().foreground
                                                            } else {
                                                                tone_color
                                                            },
                                                        )
                                                        .when(is_gone, |d| d.line_through())
                                                        .child(chip.label.clone()),
                                                )
                                                .children(chip.badges.into_iter().map(|badge| {
                                                    let color = match badge.kind {
                                                        BranchBadgeKind::Operation
                                                        | BranchBadgeKind::Gone => palette.warning,
                                                        BranchBadgeKind::Added
                                                        | BranchBadgeKind::Ahead => palette.success,
                                                        BranchBadgeKind::Removed => palette.error,
                                                        BranchBadgeKind::Behind
                                                        | BranchBadgeKind::BehindDefault => {
                                                            palette.hint
                                                        }
                                                    };
                                                    div()
                                                        .text_xs()
                                                        .text_color(color)
                                                        .child(badge.text)
                                                })),
                                        ),
                                )
                                .content(move |_, _, cx| {
                                    let query = filter_state.read(cx).value().to_ascii_lowercase();
                                    v_flex()
                                        .w(px(340.))
                                        .gap_2()
                                        .child(Input::new(&filter_state).small())
                                        .when(branch_loading, |col| {
                                            col.child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(Spinner::new().small())
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(cx.theme().muted_foreground)
                                                            .child("Loading branches…"),
                                                    ),
                                            )
                                        })
                                        .when_some(branch_error.as_ref(), |col, err| {
                                            col.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().danger)
                                                    .child(err.clone()),
                                            )
                                        })
                                        .child(
                                            v_flex()
                                                .max_h(px(240.))
                                                .overflow_y_scrollbar()
                                                .gap_0p5()
                                                .children(
                                                    choices
                                                        .iter()
                                                        .filter(|c| {
                                                            query.is_empty()
                                                                || c.name
                                                                    .to_ascii_lowercase()
                                                                    .contains(&query)
                                                        })
                                                        .enumerate()
                                                        .map(|(ix, choice)| {
                                                            let st = choice_state(
                                                                choice,
                                                                current_branch.as_ref(),
                                                            );
                                                            let blocked =
                                                                is_running || st.blocked.is_some();
                                                            let branch_name = choice.name.clone();
                                                            let view_sw = view_for_switch.clone();
                                                            h_flex()
                                                                .id(("branch-choice", ix))
                                                                .w_full()
                                                                .px_2()
                                                                .py_1()
                                                                .gap_2()
                                                                .rounded(cx.theme().radius)
                                                                .justify_between()
                                                                .when(!blocked, |el| {
                                                                    el.cursor_pointer()
                                                                        .hover(|s| {
                                                                            s.bg(cx
                                                                                .theme()
                                                                                .list_hover)
                                                                        })
                                                                        .on_click(move |_, _, cx| {
                                                                            view_sw.update(
                                                                                cx,
                                                                                |this, cx| {
                                                                                    this.switch_branch(
                                                                                        branch_name
                                                                                            .clone(),
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            );
                                                                        })
                                                                })
                                                                .when(blocked, |el| el.opacity(0.55))
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .truncate()
                                                                        .child(choice.name.clone()),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(
                                                                            cx.theme()
                                                                                .muted_foreground,
                                                                        )
                                                                        .child(st.text),
                                                                )
                                                        }),
                                                ),
                                        )
                                }),
                        )
                    }),
            )
    }
}

fn translate_pty_key(event: &KeyDownEvent) -> Option<Vec<u8>> {
    let m = &event.keystroke.modifiers;
    let key = event.keystroke.key.as_str();
    if m.control && !m.platform && !m.alt && key.len() == 1 {
        let byte = key.as_bytes()[0].to_ascii_lowercase();
        if byte.is_ascii_lowercase() {
            return Some(vec![byte - b'a' + 1]);
        }
    }
    if m.alt && !m.platform && !m.control && key.len() == 1 {
        let mut out = vec![0x1b];
        out.extend_from_slice(key.as_bytes());
        return Some(out);
    }
    if m.control && !m.platform && !m.alt {
        match key {
            "up" => return Some(b"\x1b[1;5A".to_vec()),
            "down" => return Some(b"\x1b[1;5B".to_vec()),
            "right" => return Some(b"\x1b[1;5C".to_vec()),
            "left" => return Some(b"\x1b[1;5D".to_vec()),
            _ => {}
        }
    }
    if m.shift && key == "tab" {
        return Some(b"\x1b[Z".to_vec());
    }
    match key {
        "enter" => Some(b"\r".to_vec()),
        "backspace" => Some(vec![0x7f]),
        "tab" => Some(b"\t".to_vec()),
        "escape" => Some(vec![0x1b]),
        "up" => Some(b"\x1b[A".to_vec()),
        "down" => Some(b"\x1b[B".to_vec()),
        "right" => Some(b"\x1b[C".to_vec()),
        "left" => Some(b"\x1b[D".to_vec()),
        "home" => Some(b"\x1b[H".to_vec()),
        "end" => Some(b"\x1b[F".to_vec()),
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
        _ => event
            .keystroke
            .key_char
            .as_ref()
            .map(|s| s.as_bytes().to_vec()),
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let alt_screen = self.fullscreen_parser.screen().alternate_screen();
        let view_entity = cx.entity();
        let palette = OxideTheme::read(cx).palette;
        let terminal_bg = palette.terminal_bg;
        let terminal_fg = palette.terminal_fg;
        let terminal_failed_bg = palette.terminal_failed_bg;
        let suggestion = self.inline_suggestion(cx);
        let mono_font = cx.theme().mono_font_family.clone();
        let is_running_or_alt = self.running || alt_screen;
        let view_focus_click = view_entity.clone();
        let view_ctx_bg = view_entity.clone();

        v_flex()
            .id(("terminal-session", self.tab_id))
            .test_support()
            .key_context(TERMINAL_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                view_focus_click.update(cx, |this, cx| {
                    if is_running_or_alt {
                        this.focus_handle.focus(window, cx);
                    } else {
                        this.focus_composer(window, cx);
                    }
                });
            })
            .on_drop(cx.listener(Self::on_drop_paths))
            .size_full()
            .bg(terminal_bg)
            .child(self.render_header(cx))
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
            .child(if alt_screen {
                let screen = self.fullscreen_parser.screen().clone();
                let view_resize = view_entity.clone();
                let view_sel = view_entity;
                let sel = self.fullscreen_selection;
                let anchor = self.drag_anchor.clone();
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        TerminalGridElement::new(("terminal-alt-grid", self.tab_id), screen)
                            .fill_height(true)
                            .show_cursor(true)
                            .selection(sel)
                            .drag_anchor(anchor)
                            .on_resize(move |rows, cols, cx| {
                                view_resize.update(cx, |this, cx| this.resize_pty(rows, cols, cx));
                            })
                            .on_selection(move |next_sel, cx| {
                                view_sel.update(cx, |this, cx| {
                                    this.fullscreen_selection = next_sel;
                                    cx.notify();
                                });
                            }),
                    )
                    .into_any_element()
            } else {
                let last_block_ix = self.blocks.len().saturating_sub(1);
                let first_live_ix = self.blocks.iter().position(|b| !b.restored);
                let has_restored = self.blocks.iter().any(|b| b.restored);

                v_flex()
                    .id(("terminal-block-scroll", self.tab_id))
                    .flex_1()
                    .min_h_0()
                    .track_scroll(&self.scroll_handle)
                    .overflow_y_scrollbar()
                    .context_menu(move |menu, _, _| {
                        let v_copy = view_ctx_bg.clone();
                        let v_paste = view_ctx_bg.clone();
                        let v_clear = view_ctx_bg.clone();
                        menu.item(PopupMenuItem::new("Copy").on_click(move |_, _, cx| {
                            v_copy.update(cx, |this, cx| {
                                let _ = this.copy_selection(cx);
                            });
                        }))
                        .item(PopupMenuItem::new("Paste").on_click(move |_, window, cx| {
                            if let Some(item) = cx.read_from_clipboard()
                                && let Some(text) = item.text()
                            {
                                v_paste.update(cx, |this, cx| {
                                    if this.running {
                                        this.write_bytes(text.into_bytes(), cx);
                                    } else {
                                        this.composer.update(cx, |input, cx| {
                                            input.insert(&text, window, cx);
                                        });
                                    }
                                });
                            }
                        }))
                        .separator()
                        .item(
                            PopupMenuItem::new("Clear terminal").on_click(move |_, _, cx| {
                                v_clear.update(cx, |this, cx| {
                                    this.blocks.clear();
                                    this.persist_terminal_state(cx);
                                    cx.notify();
                                });
                            }),
                        )
                    })
                    .child(div().flex_1())
                    .children(self.blocks.iter().enumerate().map(|(ix, block)| {
                        let failed = block.exit_code.is_some_and(|c| c != 0);
                        let is_running = block.started && !block.ended;
                        let screen = {
                            let guard = oxide_core::LockExt::lock_recover(&*block.parser);
                            guard.screen().clone()
                        };
                        let rail_color = if failed {
                            palette.error
                        } else if is_running {
                            palette.text_accent
                        } else {
                            cx.theme().transparent
                        };
                        let status_text = if is_running {
                            String::new()
                        } else if let Some(code) = block.exit_code {
                            let dur =
                                format_block_duration((block.completed_at_ms - block.at_ms).max(0));
                            if code == 0 {
                                dur
                            } else {
                                format!("exit {code} · {dur}")
                            }
                        } else {
                            String::new()
                        };
                        let show_restored_divider = has_restored && first_live_ix == Some(ix);
                        let view_sel = view_entity.clone();
                        let view_resize = view_entity.clone();
                        let view_ctx = view_entity.clone();
                        let block_cmd = block.command.clone();
                        let anchor = self.drag_anchor.clone();
                        let is_last = ix == last_block_ix;

                        v_flex()
                            .w_full()
                            .when(show_restored_divider, |col| {
                                col.child(
                                    div()
                                        .px_5()
                                        .py_2()
                                        .child(Separator::horizontal().label("Restored session")),
                                )
                            })
                            .child(
                                v_flex()
                                    .id(("terminal-block", ix))
                                    .w_full()
                                    .border_l_2()
                                    .border_color(rail_color)
                                    .when(ix > 0, |el| {
                                        el.border_t_1().border_color(cx.theme().border)
                                    })
                                    .pl_4()
                                    .pr_5()
                                    .py_2()
                                    .gap_1()
                                    .when(failed, |el| el.bg(terminal_failed_bg))
                                    .context_menu(move |menu, _, _| {
                                        let v_copy = view_ctx.clone();
                                        let v_clear = view_ctx.clone();
                                        let cmd_copy = block_cmd.clone();
                                        menu.item(PopupMenuItem::new("Copy").on_click(
                                            move |_, _, cx| {
                                                v_copy.update(cx, |this, cx| {
                                                    let _ = this.copy_selection(cx);
                                                });
                                            },
                                        ))
                                        .item(PopupMenuItem::new("Copy command").on_click(
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    cmd_copy.clone(),
                                                ));
                                            },
                                        ))
                                        .separator()
                                        .item(
                                            PopupMenuItem::new("Clear terminal").on_click(
                                                move |_, _, cx| {
                                                    v_clear.update(cx, |this, cx| {
                                                        this.blocks.clear();
                                                        this.persist_terminal_state(cx);
                                                        cx.notify();
                                                    });
                                                },
                                            ),
                                        )
                                    })
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_baseline()
                                            .gap_2()
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_baseline()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_family(mono_font.clone())
                                                            .text_color(if failed {
                                                                palette.error
                                                            } else if is_running {
                                                                palette.text_accent
                                                            } else {
                                                                palette.text_disabled
                                                            })
                                                            .child("$"),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .text_sm()
                                                            .font_family(mono_font.clone())
                                                            .font_semibold()
                                                            .text_color(terminal_fg)
                                                            .child(block.command.clone()),
                                                    ),
                                            )
                                            .when(!status_text.is_empty(), |row| {
                                                row.child(
                                                    div()
                                                        .text_xs()
                                                        .font_family(mono_font.clone())
                                                        .text_color(if failed {
                                                            palette.error
                                                        } else {
                                                            palette.text_disabled
                                                        })
                                                        .child(status_text),
                                                )
                                            }),
                                    )
                                    .when(block.truncated, |el| {
                                        el.child(
                                            div()
                                                .pl_4()
                                                .text_xs()
                                                .text_color(cx.theme().warning)
                                                .child("Showing the last 256 KiB of output."),
                                        )
                                    })
                                    .when(!block.output.is_empty(), |el| {
                                        let mut grid =
                                            TerminalGridElement::new(("block-grid", ix), screen)
                                                .soften_default_fg(true)
                                                .failed(failed)
                                                .selection(block.selection)
                                                .drag_anchor(anchor)
                                                .on_selection(move |next_sel, cx| {
                                                    view_sel.update(cx, |this, cx| {
                                                        if let Some(b) = this.blocks.get_mut(ix) {
                                                            b.selection = next_sel;
                                                            cx.notify();
                                                        }
                                                    });
                                                });
                                        if is_last {
                                            grid = grid.on_resize(move |rows, cols, cx| {
                                                view_resize.update(cx, |this, cx| {
                                                    this.resize_pty(rows, cols, cx);
                                                });
                                            });
                                        }
                                        el.child(div().pl_4().child(grid))
                                    }),
                            )
                    }))
                    .into_any_element()
            })
            .when(self.closed, |col| {
                col.child(
                    h_flex()
                        .px_4()
                        .py_2p5()
                        .justify_between()
                        .items_center()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Shell exited."),
                        )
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
            .when(!self.closed && !alt_screen && self.show_running, |col| {
                col.child(
                    h_flex()
                        .w_full()
                        .h_9()
                        .px_4()
                        .gap_2()
                        .items_center()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(Spinner::new().small().color(palette.text_accent))
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(palette.text_accent)
                                .child("Running"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(mono_font.clone())
                                .text_color(cx.theme().foreground)
                                .child(self.running_command.clone()),
                        )
                        .child(
                            Button::new(("terminal-interrupt", self.tab_id))
                                .outline()
                                .xsmall()
                                .icon(IconName::Square)
                                .label("Interrupt")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.interrupt(cx);
                                })),
                        ),
                )
            })
            .when(!self.closed && !alt_screen && !self.show_running, |col| {
                col.child(
                    v_flex()
                        .w_full()
                        .px_4()
                        .py_1p5()
                        .gap_1()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .bg(terminal_bg)
                        .when(!self.completion_matches.is_empty(), |box_col| {
                            box_col.child(
                                v_flex()
                                    .max_h(px(180.))
                                    .overflow_y_scrollbar()
                                    .p_1()
                                    .rounded(cx.theme().radius)
                                    .bg(cx.theme().popover)
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .gap_0p5()
                                    .children(self.completion_matches.iter().enumerate().map(
                                        |(ix, item)| {
                                            let text = item.clone();
                                            h_flex()
                                                .id(("completion-item", ix))
                                                .px_2()
                                                .py_1()
                                                .rounded(cx.theme().radius)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(cx.theme().list_hover))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.completion_matches.clear();
                                                        this.composer.update(cx, |input, cx| {
                                                            input.set_value(
                                                                text.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                        cx.notify();
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_family(mono_font.clone())
                                                        .truncate()
                                                        .child(item.clone()),
                                                )
                                        },
                                    )),
                            )
                        })
                        .when(self.history_open, |box_col| {
                            box_col.child(
                                v_flex()
                                    .max_h(px(180.))
                                    .overflow_y_scrollbar()
                                    .p_1()
                                    .rounded(cx.theme().radius)
                                    .bg(cx.theme().popover)
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .gap_0p5()
                                    .children(self.history.iter().rev().take(12).enumerate().map(
                                        |(ix, item)| {
                                            let cmd = item.command.clone();
                                            let exit_note = item
                                                .exit_code
                                                .filter(|c| *c != 0)
                                                .map(|c| format!("exit {c}"));
                                            h_flex()
                                                .id(("history-item", ix))
                                                .px_2()
                                                .py_1()
                                                .gap_2()
                                                .justify_between()
                                                .rounded(cx.theme().radius)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(cx.theme().list_hover))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.history_open = false;
                                                        this.composer.update(cx, |input, cx| {
                                                            input.set_value(
                                                                cmd.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                        cx.notify();
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_family(mono_font.clone())
                                                        .truncate()
                                                        .child(item.command.clone()),
                                                )
                                                .when_some(exit_note, |r, note| {
                                                    r.child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(palette.error)
                                                            .child(note),
                                                    )
                                                })
                                        },
                                    )),
                            )
                        })
                        .when_some(suggestion, |box_col, hint| {
                            box_col.child(
                                div()
                                    .pl_4()
                                    .text_xs()
                                    .font_family(mono_font.clone())
                                    .text_color(palette.text_disabled)
                                    .child(format!("→ {hint}")),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .items_start()
                                .child(
                                    div()
                                        .pt_1p5()
                                        .text_sm()
                                        .font_family(mono_font.clone())
                                        .text_color(palette.text_disabled)
                                        .child("$"),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Textarea::new(&self.composer)
                                            .appearance(false)
                                            .bordered(false)
                                            .small(),
                                    ),
                                ),
                        ),
                )
            })
    }
}
