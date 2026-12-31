//! The Terminal view: one sidebar Terminal tab on screen. It owns the [`TerminalModel`], which
//! holds the session's state and rules, and keeps what only a view has: input, focus, scrolling,
//! selection, menus and drawing, each in a module below.

mod blocks;
mod branch;
mod clipboard;
mod composer;
mod fullscreen;
mod input;
mod links;
mod render;
mod scroll;
mod ssh_upload;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState, TextareaState, WrappingIndent};
use gpui_kit::{
    App, AppContext as _, AsyncApp, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable as _, Hsla, Rgba, ScrollHandle, Subscription, Task, Window,
};
use oxide_core::{TerminalBranch, TerminalPlace, diag};

use self::links::{PathVerdictCache, TerminalLinkHint};
use super::command_cursor::CommandCursor;
use super::completion_menu::CompletionMenu;
use super::cursor_view::TerminalCursor;
use super::grid_element::{DragViewportGeometry, MouseTrackState, TerminalMouseTrack};
use super::history_modal::TerminalHistoryModal;
#[cfg(any(test, feature = "test-support"))]
use super::model::CommandBlock;
use super::model::{Effect, PtyWriteQueue, TerminalColors, TerminalModel};
pub use super::model::{PullRequestSighting, SshUploadStatusSnapshot};
use super::status::TerminalStatus;
use super::tab::RunningProgram;
use oxide_ui::bridge::{CoreGlobal, bridge_byte_channel_until_end, bridge_channel, run_core};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::menu::OpenMenuRow;
use oxide_ui::widgets::smooth_scroll::SmoothPixelEase;

const REMOTE_CHECK_INTERVAL: Duration = Duration::from_secs(300);
const RUNNING_INDICATOR_DELAY: Duration = Duration::from_millis(250);
/// When a command's processes are looked at again, for an agent a script takes a while to start.
const AGENT_PROCESS_RECHECK: Duration = Duration::from_secs(2);
/// A synchronized frame that never terminates is released after this long, so a program that
/// dies mid-frame cannot leave the view frozen.
const SYNC_OUTPUT_FLUSH_TIMEOUT: Duration = Duration::from_millis(200);
/// Output is redrawn at most once per display refresh. A platform that reports no refresh rate
/// (X11) paces at this 120 Hz window.
const DEFAULT_FALLBACK_FRAME_WINDOW: Duration = Duration::from_micros(8_333);
/// The redraw window never goes below this, however fast the display is: drawing faster than
/// 250 Hz spends more time on frames than output deserves.
const MIN_OUTPUT_FRAME_WINDOW: Duration = Duration::from_micros(4_000);
/// The redraw window never goes above this: the historical 60 Hz pacing, for slow displays.
const MAX_OUTPUT_FRAME_WINDOW: Duration = Duration::from_millis(16);

type PlaceChangeCallback = Arc<dyn Fn(TerminalPlace, &mut App)>;
type RunningChangeCallback = Arc<dyn Fn(Option<RunningProgram>, &mut App)>;
type ShellStartCallback = Arc<dyn Fn(u32, &mut App)>;
type PtyResizeSink = Arc<dyn Fn(u16, u16) + Send + Sync>;

/// The view's [`TerminalStatus`] changed.
pub struct TerminalStatusChanged(pub Option<TerminalStatus>);

impl EventEmitter<TerminalStatusChanged> for TerminalSessionView {}

/// A `gh pr` mutating command (such as `gh pr create` or `gh pr merge`) finished with exit code 0.
pub struct GhPrCommandFinished {
    pub project_id: Option<u32>,
}

impl EventEmitter<GhPrCommandFinished> for TerminalSessionView {}

impl EventEmitter<PullRequestSighting> for TerminalSessionView {}

/// An active SSH file upload started, progressed, finished, or was cancelled.
pub struct SshUploadChanged;

impl EventEmitter<SshUploadChanged> for TerminalSessionView {}

/// Emitted when an SSH terminal attaches to or creates a persistent `oxide-remote` session.
pub struct SshRemoteSessionAttached {
    pub connection_key: String,
    pub remote_session_id: Option<String>,
}

impl EventEmitter<SshRemoteSessionAttached> for TerminalSessionView {}

/// Emitted when an SSH terminal's output stream ends (exit or unexpected network drop).
pub struct SshShellEnded {
    pub connection_key: String,
}

impl EventEmitter<SshShellEnded> for TerminalSessionView {}

pub fn format_ssh_upload_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Opens a local file a link in the output names.
pub type OpenLocalFileCallback = Rc<dyn Fn(PathBuf, &mut Window, &mut App) + 'static>;
pub type SshHostClickCallback = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;

/// Retained terminal view for one sidebar Terminal tab.
pub struct TerminalSessionView {
    model: TerminalModel,
    pty_resize_sink: Option<PtyResizeSink>,
    on_open_file: Option<OpenLocalFileCallback>,
    on_ssh_host_click: Option<SshHostClickCallback>,
    on_restart_ssh_shell: Option<SshHostClickCallback>,
    /// The command line is being set from the history, which is not typing.
    navigating_history: bool,
    history_modal: Option<Entity<TerminalHistoryModal>>,
    /// A command just ended while the view held focus for it: the command line takes it back.
    refocus_composer: bool,
    branch_popover_open: bool,
    branch_popover_focus: FocusHandle,
    branch_highlight_ix: usize,
    branch_scroll_handle: ScrollHandle,
    restore_focus_on_branch_close: bool,
    branch_focus_filter_on_load: bool,
    branch_filter: Entity<InputState>,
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
    /// Which path tokens in the output name a path that exists, so the disk is read for a token
    /// once instead of on every frame.
    path_verdicts: PathVerdictCache,
    /// The Command block a context menu is open for, by its token.
    menu_block: OpenMenuRow<String>,
    drag_anchor: Rc<Cell<Option<(u32, u16)>>>,
    drag_mouse_pos: Rc<Cell<Option<gpui_kit::Point<gpui_kit::Pixels>>>>,
    drag_down_pos: Rc<Cell<Option<gpui_kit::Point<gpui_kit::Pixels>>>>,
    drag_geometry: Rc<Cell<Option<DragViewportGeometry>>>,
    drag_autoscroll_scheduled: bool,
    drag_autoscroll_last_tick: Option<Instant>,
    link_hint_anchor: Rc<Cell<Option<(u32, u16)>>>,
    link_hover_state: Rc<Cell<bool>>,
    mouse_track: MouseTrackState,
    /// Draws the cursor of the program on screen: the full-screen one or the running block's.
    cursor: TerminalCursor,
    /// Draws the command line's cursor while it moves.
    command_cursor: CommandCursor,
    scroll_handle: ScrollHandle,
    /// Whether incoming inline PTY output should keep `scroll_handle` pinned to the bottom.
    follow_output: bool,
    /// The candidates Tab offered for the command line's word, while they are open.
    completion: Option<CompletionMenu>,
    /// The completion menu's list, scrolled to keep the chosen candidate in view.
    completion_scroll: ScrollHandle,
    composer: Entity<TextareaState>,
    focus_handle: FocusHandle,
    on_place_change: PlaceChangeCallback,
    on_running_change: RunningChangeCallback,
    on_shell_start: ShellStartCallback,
    _bridge_tasks: Vec<Task<()>>,
    _remote_task: Option<Task<()>>,
    _indicator_task: Option<Task<()>>,
    _sync_flush_task: Option<Task<()>>,
    _link_scan_task: Option<Task<()>>,
    last_output_notify: Option<Instant>,
    /// How long output waits before a redraw, paced by the display's refresh rate.
    output_frame_window: Duration,
    _notify_coalesce_task: Option<Task<()>>,
    rewrap_generation: u64,
    _rewrap_task: Option<Task<()>>,
    _ssh_upload_task: Option<Task<()>>,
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
        let model = TerminalModel::new(
            CoreGlobal::read(cx).storage.clone(),
            tab_id,
            project_id,
            root_path,
            start_folder,
        );

        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, composer::COMPOSER_MAX_ROWS)
                // As the suggestion and the Command blocks draw a command.
                .wrapping_indent(WrappingIndent::None)
                .submit_on_enter(true)
                .placeholder("")
        });
        let branch_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches…"));
        let focus_handle = cx.focus_handle();
        let cursor = TerminalCursor::new(cx);
        let command_cursor = CommandCursor::new(composer.clone(), cursor.link(), cx);

        // The command line's own key bindings take a key before the Terminal's key listeners
        // see it, so its keys are recorded here, before any of them.
        let this = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |_, window, cx| {
            diag::best_effort(
                "record a key on the command line",
                this.read_with(cx, |this, cx| {
                    if this.composer.focus_handle(cx).is_focused(window) {
                        this.note_user_input(cx);
                    }
                }),
            );
        });

        let _subscriptions = vec![
            keys,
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
                            this.model.leave_history();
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
            // The redraw window follows the display the window sits on.
            cx.observe_window_display(window, |this, window, cx| {
                this.output_frame_window =
                    output_frame_window_for_refresh(window.refresh_interval(cx));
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
            model,
            pty_resize_sink: None,
            on_open_file: None,
            on_ssh_host_click: None,
            on_restart_ssh_shell: None,
            navigating_history: false,
            history_modal: None,
            refocus_composer: false,
            branch_popover_open: false,
            branch_popover_focus: cx.focus_handle(),
            branch_highlight_ix: 0,
            branch_scroll_handle: ScrollHandle::new(),
            restore_focus_on_branch_close: false,
            branch_focus_filter_on_load: false,
            branch_filter,
            wheel_lines: 0.0,
            fullscreen_scroll_offset_px: 0.0,
            fullscreen_scroll_ease: SmoothPixelEase::default(),
            fullscreen_scroll_tick_scheduled: false,
            inline_scroll_ease: SmoothPixelEase::default(),
            inline_scroll_tick_scheduled: false,
            fullscreen_selection: None,
            link_hint: None,
            path_verdicts: Rc::new(RefCell::new(Default::default())),
            menu_block: OpenMenuRow::default(),
            drag_anchor: Rc::new(Cell::new(None)),
            drag_mouse_pos: Rc::new(Cell::new(None)),
            drag_down_pos: Rc::new(Cell::new(None)),
            drag_geometry: Rc::new(Cell::new(None)),
            drag_autoscroll_scheduled: false,
            drag_autoscroll_last_tick: None,
            link_hint_anchor: Rc::new(Cell::new(None)),
            link_hover_state: Rc::new(Cell::new(false)),
            mouse_track: Rc::new(RefCell::new(TerminalMouseTrack::default())),
            cursor,
            command_cursor,
            scroll_handle: ScrollHandle::new(),
            follow_output: true,
            completion: None,
            completion_scroll: ScrollHandle::new(),
            composer,
            focus_handle,
            on_place_change,
            on_running_change,
            on_shell_start,
            _bridge_tasks: Vec::new(),
            _remote_task: remote_task,
            _indicator_task: None,
            _sync_flush_task: None,
            _link_scan_task: None,
            last_output_notify: None,
            output_frame_window: output_frame_window_for_refresh(window.refresh_interval(cx)),
            _notify_coalesce_task: None,
            rewrap_generation: 0,
            _rewrap_task: None,
            _ssh_upload_task: None,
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
        if self.model.running || self.model.fullscreen_parser_active() {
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
        self.model.shell_id
    }

    pub fn is_closed(&self) -> bool {
        self.model.closed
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
        self.model.shell_id = Some(shell_id);
        self.model.branch = Some(branch);
        cx.notify();
    }

    pub fn set_on_ssh_host_click(
        &mut self,
        callback: impl Fn(String, &mut Window, &mut App) + 'static,
    ) {
        self.on_ssh_host_click = Some(Rc::new(callback));
    }

    pub fn set_on_restart_ssh_shell(
        &mut self,
        callback: impl Fn(String, &mut Window, &mut App) + 'static,
    ) {
        self.on_restart_ssh_shell = Some(Rc::new(callback));
    }

    pub fn set_ssh(&mut self, ssh: Option<oxide_core::TerminalSshHost>, cx: &mut Context<Self>) {
        self.model.ssh = ssh;
        cx.notify();
    }

    pub fn start_ssh_shell(&mut self, connection_key: String, cx: &mut Context<Self>) {
        self.attach_ssh_shell_in_cwd(connection_key, None, None, cx);
    }

    pub fn attach_ssh_shell(
        &mut self,
        connection_key: String,
        remote_session_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.attach_ssh_shell_in_cwd(connection_key, remote_session_id, None, cx);
    }

    pub fn attach_ssh_shell_in_cwd(
        &mut self,
        connection_key: String,
        remote_session_id: Option<String>,
        initial_cwd: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let fallback_cwd = initial_cwd
            .or_else(|| self.model.shell_cwd.clone())
            .or_else(|| self.model.take_restore_cwd());
        if let Some(old_id) = self.forget_shell(cx) {
            let core = Arc::clone(&CoreGlobal::read(cx).core);
            cx.background_executor()
                .spawn(async move {
                    diag::best_effort("close old terminal", core.close_terminal(old_id));
                })
                .detach();
        }
        // Native SSH terminals never type a local `cd` / `Set-Location` return line into the PTY.
        let _ = self.model.take_restore_cwd();

        let cols = self.model.pty_cols.max(1);
        let rows = self.model.pty_rows.max(1);
        let attached_existing = remote_session_id.is_some();
        run_core(
            cx,
            move |core| {
                let summary = match remote_session_id {
                    Some(sid) => core
                        .attach_ssh_terminal(&connection_key, &sid, cols, rows)
                        .or_else(|_| {
                            core.open_ssh_terminal_in_cwd(
                                &connection_key,
                                cols,
                                rows,
                                fallback_cwd.clone(),
                            )
                        })?,
                    None => {
                        core.open_ssh_terminal_in_cwd(&connection_key, cols, rows, fallback_cwd)?
                    }
                };
                let out_rx = core.subscribe_terminal(summary.id)?;
                let place_rx = core.subscribe_terminal_place(summary.id)?;
                let branch_rx = core.subscribe_terminal_branch(summary.id)?;
                let remote_rx = summary
                    .remote_session_id
                    .is_some()
                    .then(|| core.subscribe_terminal_remote_events(summary.id))
                    .transpose()?;
                Ok::<_, oxide_core::Error>((summary, out_rx, place_rx, branch_rx, remote_rx))
            },
            move |this, result, cx| match result {
                Ok((summary, out_rx, place_rx, branch_rx, remote_rx)) => {
                    this.model.ssh = summary.ssh.clone();
                    this.model.is_persistent_ssh = summary.remote_session_id.is_some();
                    this.model.replay_bytes_remaining = summary.replay_bytes;
                    if let Some(ssh) = &summary.ssh {
                        cx.emit(SshRemoteSessionAttached {
                            connection_key: ssh.connection_key.clone(),
                            remote_session_id: summary.remote_session_id.clone(),
                        });
                    }
                    this.attach_shell_streams(
                        summary.id, out_rx, place_rx, branch_rx, remote_rx, cx,
                    );
                    if attached_existing {
                        cx.notify();
                    }
                }
                Err(err) => {
                    this.model.shell_failed_to_start(err.to_string());
                    this.apply_effects(cx);
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn start_shell(&mut self, cx: &mut Context<Self>) {
        if let Some(old_id) = self.forget_shell(cx) {
            let core = Arc::clone(&CoreGlobal::read(cx).core);
            cx.background_executor()
                .spawn(async move {
                    diag::best_effort("close old terminal", core.close_terminal(old_id));
                })
                .detach();
        }

        let project_id = self.model.project_id;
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
                    this.attach_shell_streams(summary.id, out_rx, place_rx, branch_rx, None, cx);
                }
                Err(err) => {
                    this.model.shell_failed_to_start(err.to_string());
                    this.apply_effects(cx);
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn attach_shell_streams(
        &mut self,
        shell_id: u32,
        out_rx: crossbeam_channel::Receiver<Vec<u8>>,
        place_rx: crossbeam_channel::Receiver<TerminalPlace>,
        branch_rx: crossbeam_channel::Receiver<Option<TerminalBranch>>,
        remote_rx: Option<crossbeam_channel::Receiver<oxide_core::RemoteTerminalEvent>>,
        cx: &mut Context<Self>,
    ) {
        self.shell_started(shell_id, cx);
        let out_task = bridge_byte_channel_until_end(
            out_rx,
            cx,
            |this, chunk, cx| {
                this.process_pty_bytes(chunk, cx);
            },
            move |this, cx| this.output_channel_ended(shell_id, cx),
        );
        let place_task = bridge_channel(place_rx, cx, |this, places, cx| {
            if let Some(place) = places.into_iter().last() {
                this.model.enter_place(&place);
                (this.on_place_change)(place, cx);
                cx.notify();
            }
        });
        let branch_task = bridge_channel(branch_rx, cx, |this, branches, cx| {
            if let Some(branch) = branches.into_iter().last() {
                this.model.branch = branch;
                cx.notify();
            }
        });
        let mut bridge_tasks = vec![out_task, place_task, branch_task];
        if let Some(remote_rx) = remote_rx {
            let remote_task = bridge_channel(remote_rx, cx, |this, events, cx| {
                for event in events {
                    match event {
                        oxide_core::RemoteTerminalEvent::ForegroundPrograms(programs) => {
                            this.model.apply_remote_foreground_programs(&programs);
                        }
                        oxide_core::RemoteTerminalEvent::Status(status) => {
                            this.model.apply_remote_status(status);
                        }
                    }
                }
                this.apply_effects(cx);
                cx.notify();
            });
            bridge_tasks.push(remote_task);
        }
        self._bridge_tasks = bridge_tasks;
        cx.notify();
    }

    /// The shell just started: types into it what waited for it.
    fn shell_started(&mut self, shell_id: u32, cx: &mut Context<Self>) {
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let queue = PtyWriteQueue::new(move |bytes| {
            diag::best_effort("write terminal", core.write_terminal(shell_id, bytes));
        });
        self.model.attach_shell(shell_id, queue);
        (self.on_shell_start)(shell_id, cx);
        if let Some(line) = self.model.take_return_line() {
            self.write_bytes(line.into_bytes(), cx);
        }
    }

    /// Lets go of the current shell before a new one starts, and returns its id.
    fn forget_shell(&mut self, cx: &mut Context<Self>) -> Option<u32> {
        let old_id = self.model.forget_shell();
        self._bridge_tasks.clear();
        self.apply_effects(cx);
        old_id
    }

    #[cfg(test)]
    pub(crate) fn set_pty_write_sink(&mut self, sink: impl Fn(&[u8]) + Send + Sync + 'static) {
        self.model.pty_write_sink = Some(Arc::new(sink));
    }

    #[cfg(test)]
    pub(crate) fn set_pty_resize_sink(&mut self, sink: impl Fn(u16, u16) + Send + Sync + 'static) {
        self.pty_resize_sink = Some(Arc::new(sink));
    }

    #[cfg(test)]
    fn toggle_ssh_peek_blocks(&mut self, cx: &mut Context<Self>) {
        if self.model.ssh_session.is_some() {
            self.model.ssh_peek_blocks = !self.model.ssh_peek_blocks;
            cx.notify();
        }
    }

    /// The user pressed a key, pasted, dropped or clicked here: a cursor move that soon follows
    /// may slide.
    fn note_user_input(&self, cx: &App) {
        self.cursor.user_input(cx.background_executor().now());
    }

    fn send_focus_report(&mut self, focused: bool, cx: &mut Context<Self>) {
        self.model.send_focus_report(focused);
        self.apply_effects(cx);
    }

    fn write_bytes(&self, bytes: Vec<u8>, cx: &App) {
        if let Some(queue) = self.model.write(bytes) {
            cx.background_executor()
                .spawn(async move { queue.drain() })
                .detach();
        }
    }

    /// Does what the model asked for since the last call.
    fn apply_effects(&mut self, cx: &mut Context<Self>) {
        for effect in self.model.take_effects() {
            match effect {
                Effect::Write(bytes) => self.write_bytes(bytes, cx),
                Effect::CopyToClipboard(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                Effect::StatusChanged(status) => cx.emit(TerminalStatusChanged(status)),
                Effect::RunningChanged(program) => (self.on_running_change)(program, cx),
                Effect::PullRequest(sighting) => cx.emit(sighting),
                Effect::GhPrCommandFinished => cx.emit(GhPrCommandFinished {
                    project_id: self.model.project_id,
                }),
                Effect::SshUploadChanged => cx.emit(SshUploadChanged),
                Effect::SshUploadCancelled => self._ssh_upload_task = None,
                Effect::CommandStarted { probe } => {
                    self.history_modal = None;
                    self.follow_running_command(probe, cx);
                }
                Effect::CommandEnded => {
                    self._indicator_task = None;
                    self.refocus_composer = true;
                }
                Effect::ShellReset => {
                    self.history_modal = None;
                    self._sync_flush_task = None;
                    self.last_output_notify = None;
                    self._notify_coalesce_task = None;
                }
                Effect::FullscreenReset => self.forget_fullscreen_view(),
                Effect::LeftFullscreen => {
                    self.forget_fullscreen_view();
                    self.wheel_lines = 0.0;
                }
                Effect::ScrollbackGrew(rows) => self.keep_scroll_position(rows, cx),
                Effect::LinksScanned => self._link_scan_task = None,
            }
        }
    }

    /// Shows a command as running once it has lasted, and with `probe` looks at its processes.
    /// Persistent `oxide-remote` sessions receive foreground process trees out-of-band, so they
    /// skip periodic SSH exec `ps` probes.
    fn follow_running_command(&mut self, probe: bool, cx: &mut Context<Self>) {
        let should_probe = probe && !self.model.is_persistent_ssh;
        self._indicator_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(RUNNING_INDICATOR_DELAY)
                .await;
            let _updated = this.update(cx, |this, cx| {
                if this.model.show_running_command() {
                    this.apply_effects(cx);
                    if should_probe {
                        this.probe_foreground_programs(cx);
                    }
                    cx.notify();
                }
            });
            if should_probe {
                cx.background_executor().timer(AGENT_PROCESS_RECHECK).await;
                let _updated = this.update(cx, |this, cx| this.probe_foreground_programs(cx));
            }
        }));
    }

    /// The view's output channel ended. Core ends it when the shell's output ends, and also drops a
    /// view that fell behind, so ask Core which: only the first is the shell exiting.
    fn output_channel_ended(&mut self, shell_id: u32, cx: &mut Context<Self>) {
        run_core(
            cx,
            move |core| core.terminal_output_ended(shell_id),
            move |this, ended, cx| {
                // A shell Core no longer has is gone too.
                if this.model.shell_id == Some(shell_id) && ended.unwrap_or(true) {
                    this.shell_exited(cx);
                }
            },
        )
        .detach();
    }

    /// The shell is gone: its unfinished blocks end with no exit status.
    fn shell_exited(&mut self, cx: &mut Context<Self>) {
        self.model.shell_exited();
        self.apply_effects(cx);
        if let Some(ssh) = &self.model.ssh {
            cx.emit(SshShellEnded {
                connection_key: ssh.connection_key.clone(),
            });
        }
        cx.notify();
    }

    fn process_pty_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let follow = self.follows_output();
        let force_notify = self.model.process_output(bytes, terminal_colors(cx));
        let completed_sync_frame = self.model.take_completed_sync_frame();
        self.apply_effects(cx);
        if follow {
            self.scroll_handle.scroll_to_bottom();
        }
        self.notify_output(force_notify, completed_sync_frame, cx);
        self.schedule_link_scan(cx);
    }

    /// Redraws for new output at most once a frame, and holds it back while the program asks for
    /// synchronized output. A `?2026l` that a `?2026h` in the same chunk followed completes a
    /// frame: it paints at once, and the next frame gets its own safety timer instead of inheriting
    /// the finished frame's.
    fn notify_output(
        &mut self,
        force_notify: bool,
        completed_sync_frame: bool,
        cx: &mut Context<Self>,
    ) {
        if self.model.sync_output {
            if completed_sync_frame {
                self.last_output_notify = Some(Instant::now());
                cx.notify();
                // Drop the finished frame's timer so the new frame's runs the full timeout.
                self._sync_flush_task = None;
            }
            if self._sync_flush_task.is_none() {
                self._sync_flush_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                    cx.background_executor()
                        .timer(SYNC_OUTPUT_FLUSH_TIMEOUT)
                        .await;
                    let _updated = this.update(cx, |this, cx| {
                        this.model.flush_sync_output();
                        this._sync_flush_task = None;
                        this.last_output_notify = Some(Instant::now());
                        cx.notify();
                    });
                }));
            }
        } else {
            self._sync_flush_task = None;
            let frame_window = self.output_frame_window;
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

    /// Looks for the running block's agent CLI among the foreground processes of its shell, which
    /// name it whatever alias, function or script started it.
    fn probe_foreground_programs(&self, cx: &mut Context<Self>) {
        let (Some(token), Some(shell_id)) = (self.model.active_token.clone(), self.model.shell_id)
        else {
            return;
        };
        run_core(
            cx,
            move |core| core.terminal_running_programs(&[shell_id]),
            move |this, programs, cx| this.learn_foreground_programs(&token, &programs, cx),
        )
        .detach();
    }

    fn learn_foreground_programs(
        &mut self,
        token: &str,
        programs: &[String],
        cx: &mut Context<Self>,
    ) {
        let entered_ssh =
            self.model
                .learn_foreground_programs(token, programs, terminal_colors(cx));
        self.apply_effects(cx);
        if entered_ssh {
            cx.notify();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn set_running(&mut self, running: bool, command: String, cx: &mut Context<Self>) {
        self.model.set_running(running, command);
        self.apply_effects(cx);
    }

    pub fn submit_command(
        &mut self,
        raw_command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = raw_command.trim();
        if trimmed.is_empty() || self.model.running || self.model.closed {
            return;
        }
        if trimmed == "clear" {
            self.model.clear_blocks();
            self.composer.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            cx.notify();
            return;
        }
        let Some(shell_id) = self.model.shell_id else {
            return;
        };
        let command = raw_command.trim_end_matches('\n').to_string();
        let token = self.enter_command(command.clone(), window, cx);
        self.send_block(shell_id, command, token, cx);
    }

    /// Takes `command` off the command line into a new block, and gives the keyboard to it.
    /// Returns the block's token.
    fn enter_command(
        &mut self,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let token = self.begin_block(command, cx);
        self.composer.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.focus_handle.focus(window, cx);
        self.command_cursor
            .command_entered(self.focus_handle.clone());
        token
    }

    /// Enters `command` as a new block, at the bottom of the output. Returns the block's token.
    fn begin_block(&mut self, command: String, cx: &mut Context<Self>) -> String {
        self.completion = None;
        let token = self.model.begin_block(command);
        self.apply_effects(cx);
        self.follow_output = true;
        self.scroll_handle.scroll_to_bottom();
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
                    this.model.command_failed_to_start(&err);
                    this.apply_effects(cx);
                    cx.notify();
                }
            },
        )
        .detach();
    }

    /// Runs `command` as far as the view is concerned and shows `output` from it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn run_command_for_test(&mut self, command: &str, output: &str, cx: &mut Context<Self>) {
        let token = "blk-test".to_string();
        let mut block = CommandBlock::new(token.clone(), command.into(), 24, 80);
        block.started = true;
        self.model.blocks.push(block);
        self.model.active_token = Some(token);
        self.set_running(true, command.into(), cx);
        self.process_pty_bytes(output.as_bytes(), cx);
    }
}

fn terminal_colors(cx: &App) -> TerminalColors {
    let palette = OxideTheme::read(cx).palette;
    TerminalColors {
        fg: hsla_to_rgb8(palette.terminal_fg),
        bg: hsla_to_rgb8(palette.terminal_bg),
    }
}

/// The window output coalescing waits between redraws, paced by the display's refresh interval:
/// one refresh per redraw, clamped to [`MIN_OUTPUT_FRAME_WINDOW`]..[`MAX_OUTPUT_FRAME_WINDOW`].
/// A platform that reports no rate paces at [`DEFAULT_FALLBACK_FRAME_WINDOW`].
pub(crate) fn output_frame_window_for_refresh(refresh: Option<Duration>) -> Duration {
    refresh
        .unwrap_or(DEFAULT_FALLBACK_FRAME_WINDOW)
        .clamp(MIN_OUTPUT_FRAME_WINDOW, MAX_OUTPUT_FRAME_WINDOW)
}

fn hsla_to_rgb8(color: Hsla) -> (u8, u8, u8) {
    let rgb: Rgba = color.to_rgb();
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (to_u8(rgb.r), to_u8(rgb.g), to_u8(rgb.b))
}
