//! Sidebar Files view: the selected Terminal's folder as a lazy tree that follows the shell, with
//! inline file creation and reveal/copy actions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, scroll::Scrollbar,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Pixels, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    UniformListScrollHandle, Window, div, img, px, uniform_list,
};
use oxide_core::{FileEntry, FolderWatcher, TrashedItem};

use crate::assets::LucideIcon;
use crate::bridge::run_core;
use crate::editor::entry_name::entry_name_problem;
use crate::editor::file_icons::{file_icon_path, folder_icon_path};
use crate::shared::menu::{context_menu_item, context_menu_item_lucide, copied_path, reveal_label};
use crate::terminal::sidebar_entries::readable_path;
use crate::theme::OxideTheme;
use crate::theme::scale::{space, text};

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKind {
    /// A file or folder on disk.
    Entry,
    /// The row where the name of a new file is typed; it exists on disk only once named.
    PendingName,
    /// The sentence under a name field saying why the typed name cannot be used.
    NameProblem,
}

#[derive(Clone)]
struct FlattenedRow {
    entry: FileEntry,
    depth: usize,
    kind: RowKind,
}

/// Drag payload emitted when dragging a file or folder row from [`FilesView`] into a terminal.
#[derive(Clone, Debug)]
pub struct DraggedFilePath {
    pub full_path: PathBuf,
    pub label: SharedString,
    pub is_dir: bool,
}

struct DraggedFileGhost {
    label: SharedString,
    is_dir: bool,
}

impl Render for DraggedFileGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let light = !OxideTheme::read(cx).palette.is_dark;
        h_flex()
            .px_2p5()
            .py_1()
            .gap_1p5()
            .items_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .text_xs()
            .child(
                img(if self.is_dir {
                    folder_icon_path(&self.label, false, light)
                } else {
                    file_icon_path(&self.label, light)
                })
                .size_3p5()
                .flex_none(),
            )
            .child(self.label.clone())
    }
}

type OpenFileCallback = Rc<dyn Fn(oxide_core::TerminalFileTarget, bool, &mut Window, &mut App)>;

/// The sidebar's Files view: the folder of the selected Terminal, following it as the shell moves.
pub struct FilesView {
    /// The selected Terminal's shell, once it has started.
    terminal_id: Option<u32>,
    /// The folder that shell reported last.
    folder: Option<String>,
    /// Whether the Terminal is running a command; the listing reloads when it ends.
    busy: bool,
    expanded: BTreeSet<String>,
    entries: BTreeMap<String, Vec<FileEntry>>,
    cached_rows: Vec<FlattenedRow>,
    loading_dirs: BTreeSet<String>,
    selected_path: Option<String>,
    copied_path: Option<String>,
    _copy_reset_task: Option<Task<()>>,
    scroll_handle: UniformListScrollHandle,
    new_file_parent: Option<String>,
    new_file_is_dir: bool,
    new_file_input: Option<Entity<InputState>>,
    _new_file_sub: Option<Subscription>,
    rename_target: Option<String>,
    rename_input: Option<Entity<InputState>>,
    _rename_sub: Option<Subscription>,
    /// Why the name typed in the new-entry or rename field cannot be used, shown under it.
    name_problem: Option<String>,
    /// Watches the folder and its open subfolders, so the list follows the disk on its own.
    watcher: Option<FolderWatcher>,
    /// Bumped on each new watch, so a watcher that arrives late does not replace a newer one.
    watch_generation: u64,
    _watch_poll: Task<()>,
    error: Option<String>,
    focus_handle: FocusHandle,
    on_open_file: OpenFileCallback,
}

impl FilesView {
    pub fn new(on_open_file: OpenFileCallback, cx: &mut Context<Self>) -> Self {
        Self {
            terminal_id: None,
            folder: None,
            busy: false,
            expanded: BTreeSet::new(),
            entries: BTreeMap::new(),
            cached_rows: Vec::new(),
            loading_dirs: BTreeSet::new(),
            selected_path: None,
            copied_path: None,
            _copy_reset_task: None,
            scroll_handle: UniformListScrollHandle::new(),
            new_file_parent: None,
            new_file_is_dir: false,
            new_file_input: None,
            _new_file_sub: None,
            rename_target: None,
            rename_input: None,
            _rename_sub: None,
            name_problem: None,
            watcher: None,
            watch_generation: 0,
            _watch_poll: cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                    let Ok(()) = weak.update(cx, |this, cx| {
                        if this
                            .watcher
                            .as_ref()
                            .is_some_and(FolderWatcher::take_changed)
                        {
                            this.refresh(cx);
                        }
                    }) else {
                        break;
                    };
                }
            }),
            error: None,
            focus_handle: cx.focus_handle(),
            on_open_file,
        }
    }

    /// Moves the keyboard focus into the file tree.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    /// Follows the selected Terminal: a new Terminal or folder shows that folder from its top;
    /// a command that ends in the same folder reloads what is shown, since it may have changed it.
    pub fn set_terminal(
        &mut self,
        terminal_id: Option<u32>,
        folder: Option<String>,
        busy: bool,
        cx: &mut Context<Self>,
    ) {
        let moved = self.terminal_id != terminal_id || self.folder != folder;
        let finished = self.busy && !busy;
        let changed = moved || self.busy != busy;
        self.busy = busy;
        if moved {
            self.terminal_id = terminal_id;
            self.folder = folder;
            self.expanded.clear();
            self.entries.clear();
            self.cached_rows.clear();
            self.loading_dirs.clear();
            self.selected_path = None;
            self.copied_path = None;
            self._copy_reset_task = None;
            self.cancel_new_file(cx);
            self.error = None;
            self.load_dir(String::new(), cx);
            self.rewatch(cx);
        } else if finished {
            self.refresh(cx);
        }
        if changed {
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let mut dirs_to_reload: Vec<String> = vec![String::new()];
        dirs_to_reload.extend(self.expanded.iter().cloned());
        for dir in dirs_to_reload {
            self.load_dir(dir, cx);
        }
    }

    /// Watches the folder and every open subfolder again, after the folder or the open
    /// subfolders changed.
    fn rewatch(&mut self, cx: &mut Context<Self>) {
        self.watch_generation += 1;
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            self.watcher = None;
            return;
        };
        // The old watcher keeps reporting until the new one replaces it, so a change made while
        // the new one starts is not missed.
        let generation = self.watch_generation;
        let mut dirs: Vec<String> = vec![String::new()];
        dirs.extend(self.expanded.iter().cloned());
        run_core(
            cx,
            move |core| core.watch_terminal_folders(terminal_id, &folder, &dirs),
            move |this, result, _cx| {
                if this.watch_generation == generation {
                    // A folder that cannot be watched still lists; it just stops following
                    // the disk until the shell moves or a command ends.
                    this.watcher = result.ok().flatten();
                }
            },
        )
        .detach();
    }

    fn load_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        if !self.loading_dirs.insert(dir.clone()) {
            return;
        }
        cx.notify();

        let dir_for_work = dir.clone();
        run_core(
            cx,
            move |core| core.list_terminal_dir(terminal_id, &dir_for_work),
            move |this, result, cx| {
                this.loading_dirs.remove(&dir);
                if this.terminal_id != Some(terminal_id)
                    || this.folder.as_deref() != Some(folder.as_str())
                {
                    return;
                }
                match result {
                    // The shell moved on before Core listed it: the new folder loads on its own.
                    Ok(listing) if listing.folder != folder => {}
                    Ok(listing) => {
                        // Core lists folders first, then names in natural order.
                        let items = listing.entries;
                        if dir.is_empty() {
                            this.error = None;
                        }
                        this.entries.insert(dir, items);
                        this.rebuild_flattened_rows();
                    }
                    // A subfolder a command removed simply folds away.
                    Err(_) if !dir.is_empty() => {
                        this.expanded.remove(&dir);
                        this.entries.remove(&dir);
                        this.rebuild_flattened_rows();
                    }
                    Err(err) => {
                        this.entries.clear();
                        this.rebuild_flattened_rows();
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn toggle_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        self.selected_path = Some(dir.clone());
        if self.expanded.contains(&dir) {
            self.expanded.remove(&dir);
        } else {
            self.expanded.insert(dir.clone());
            if !self.entries.contains_key(&dir) {
                self.load_dir(dir, cx);
            }
        }
        self.rebuild_flattened_rows();
        self.rewatch(cx);
        cx.notify();
    }

    fn active_parent_dir(&self) -> String {
        let Some(selected) = &self.selected_path else {
            return String::new();
        };
        if self.entries.contains_key(selected) || self.expanded.contains(selected) {
            return selected.clone();
        }
        if let Some((parent, _)) = selected.rsplit_once('/') {
            return parent.to_string();
        }
        String::new()
    }

    pub fn start_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.active_parent_dir();
        self.start_new_entry_in(parent, false, window, cx);
    }

    fn start_new_entry_in(
        &mut self,
        parent: String,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_id.is_none() || self.folder.is_none() {
            return;
        }
        self.cancel_rename(cx);
        if !parent.is_empty() && self.expanded.insert(parent.clone()) {
            if !self.entries.contains_key(&parent) {
                self.load_dir(parent.clone(), cx);
            }
            self.rewatch(cx);
        }
        // Like a code editor's explorer: an unnamed row appears in the tree; Enter with a
        // name creates the entry, Enter without one does nothing, and leaving the row drops it.
        let input = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => this.check_typed_name(cx),
                InputEvent::PressEnter { .. } => this.commit_new_file(window, cx),
                InputEvent::Blur => this.cancel_new_file(cx),
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        self.new_file_parent = Some(parent);
        self.new_file_is_dir = is_dir;
        self.new_file_input = Some(input);
        self._new_file_sub = Some(sub);
        self.error = None;
        self.rebuild_flattened_rows();
        if let Some(ix) = self
            .cached_rows
            .iter()
            .position(|row| row.kind == RowKind::PendingName)
        {
            self.scroll_handle
                .scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn cancel_new_file(&mut self, cx: &mut Context<Self>) {
        if self.new_file_input.is_none() {
            return;
        }
        self.new_file_parent = None;
        self.new_file_is_dir = false;
        self.new_file_input = None;
        self._new_file_sub = None;
        self.name_problem = None;
        self.rebuild_flattened_rows();
        cx.notify();
    }

    fn commit_new_file(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        let Some(input) = self.new_file_input.clone() else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        if raw.is_empty() || self.name_problem.is_some() {
            return;
        }
        let rel = match self.new_file_parent.as_deref() {
            Some(parent) if !parent.is_empty() && !raw.contains('/') && !raw.contains('\\') => {
                format!("{parent}/{raw}")
            }
            _ => raw,
        };
        let is_dir = self.new_file_is_dir;
        self.cancel_new_file(cx);

        let rel_for_work = rel.clone();
        run_core(
            cx,
            move |core| {
                if is_dir {
                    core.create_terminal_dir(terminal_id, &folder, &rel_for_work)
                } else {
                    core.create_terminal_file(terminal_id, &folder, &rel_for_work)
                }
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    let parent = rel
                        .rsplit_once('/')
                        .map(|(p, _)| p.to_string())
                        .unwrap_or_default();
                    this.selected_path = Some(rel.clone());
                    if !parent.is_empty() && this.expanded.insert(parent.clone()) {
                        this.rebuild_flattened_rows();
                        this.rewatch(cx);
                    }
                    this.load_dir(parent, cx);
                    this.error = None;
                    if is_dir {
                        this.expanded.insert(rel.clone());
                        this.load_dir(rel, cx);
                        this.rewatch(cx);
                    } else {
                        this.open_file(rel, true, cx);
                    }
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

    /// Says under the open name field why the typed name cannot be used, and clears the
    /// sentence once it can.
    fn check_typed_name(&mut self, cx: &mut Context<Self>) {
        let (input, parent, renaming) = if let Some(input) = &self.new_file_input {
            (
                input,
                self.new_file_parent.clone().unwrap_or_default(),
                None,
            )
        } else if let (Some(input), Some(target)) = (&self.rename_input, &self.rename_target) {
            let name = target.rsplit_once('/').map_or(target.as_str(), |(_, n)| n);
            (input, parent_of(target), Some(name.to_string()))
        } else {
            return;
        };
        let typed = input.read(cx).value().trim().to_string();
        let siblings = self.entries.get(&parent).map(Vec::as_slice).unwrap_or(&[]);
        let problem = entry_name_problem(&typed, siblings, renaming.as_deref());
        if problem != self.name_problem {
            self.name_problem = problem;
            self.rebuild_flattened_rows();
            cx.notify();
        }
    }

    fn start_rename(&mut self, rel_path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_id.is_none() || self.folder.is_none() {
            return;
        }
        self.cancel_new_file(cx);
        let current_name = rel_path
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(rel_path.as_str())
            .to_string();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(current_name, window, cx);
            state
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => this.check_typed_name(cx),
                InputEvent::PressEnter { .. } => this.commit_rename(window, cx),
                InputEvent::Blur => this.cancel_rename(cx),
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        self.rename_target = Some(rel_path);
        self.rename_input = Some(input);
        self._rename_sub = Some(sub);
        self.name_problem = None;
        self.error = None;
        cx.notify();
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        if self.rename_input.is_none() {
            return;
        }
        self.rename_target = None;
        self.rename_input = None;
        self._rename_sub = None;
        self.name_problem = None;
        self.rebuild_flattened_rows();
        cx.notify();
    }

    fn commit_rename(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        let (Some(from), Some(input)) = (self.rename_target.clone(), self.rename_input.clone())
        else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        if self.name_problem.is_some() {
            return;
        }
        self.cancel_rename(cx);
        if raw.is_empty() {
            return;
        }
        let parent = from
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        let to = if !parent.is_empty() && !raw.contains('/') && !raw.contains('\\') {
            format!("{parent}/{raw}")
        } else {
            raw
        };
        if to == from {
            return;
        }
        let from_for_work = from.clone();
        let to_for_work = to.clone();
        run_core(
            cx,
            move |core| {
                core.rename_terminal_entry(terminal_id, &folder, &from_for_work, &to_for_work)
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    if this.selected_path.as_deref() == Some(from.as_str()) {
                        this.selected_path = Some(to.clone());
                    }
                    if this.expanded.remove(&from) {
                        this.expanded.insert(to);
                        this.rewatch(cx);
                    }
                    this.load_dir(parent, cx);
                    this.error = None;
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

    /// Moves an entry to the system Trash (never deleting it) and offers Undo where the OS can
    /// put it back (ADR-0031). A failure is reported and leaves the entry where it was.
    fn trash_entry(&mut self, rel_path: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        let window_handle = window.window_handle();
        let rel_for_work = rel_path.clone();
        run_core(
            cx,
            move |core| core.trash_terminal_entry(terminal_id, &folder, &rel_for_work),
            move |this, result, cx| {
                let name = rel_path
                    .rsplit_once('/')
                    .map_or(rel_path.as_str(), |(_, name)| name)
                    .to_string();
                let note = match result {
                    Ok(trashed) => {
                        if this.selected_path.as_deref() == Some(rel_path.as_str()) {
                            this.selected_path = None;
                        }
                        this.expanded.retain(|dir| {
                            dir != &rel_path && !dir.starts_with(&format!("{rel_path}/"))
                        });
                        this.load_dir(parent_of(&rel_path), cx);
                        this.rewatch(cx);
                        this.error = None;
                        cx.notify();
                        trashed_notification(&name, trashed, cx.entity().downgrade())
                    }
                    Err(err) => trash_failed_notification(&name, &err.to_string()),
                };
                let _shown = cx.update_window(window_handle, |_, window, cx| {
                    window.push_notification(note, cx);
                });
            },
        )
        .detach();
    }

    /// Puts back an entry [`Self::trash_entry`] trashed, then shows it again if the view still
    /// shows the folder it was in.
    fn restore_entry(&mut self, trashed: TrashedItem, window: &mut Window, cx: &mut Context<Self>) {
        let window_handle = window.window_handle();
        let original = trashed.original().to_path_buf();
        run_core(
            cx,
            move |core| core.restore_trashed_entry(&trashed),
            move |this, result, cx| match result {
                Ok(()) => {
                    let parent = this.folder.as_deref().and_then(|folder| {
                        let rel = original.strip_prefix(folder).ok()?.parent()?;
                        Some(rel.to_string_lossy().replace('\\', "/"))
                    });
                    if let Some(parent) = parent {
                        this.load_dir(parent, cx);
                        this.rewatch(cx);
                    }
                    cx.notify();
                }
                Err(err) => {
                    let message = format!("Couldn't put it back. {err}");
                    let _shown = cx.update_window(window_handle, |_, window, cx| {
                        window.push_notification(Notification::error(message), cx);
                    });
                }
            },
        )
        .detach();
    }

    fn copy_relative_path(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(rel_path.to_string()));
        self.copied_path = Some(rel_path.to_string());
        cx.notify();
        let target = rel_path.to_string();
        self._copy_reset_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _updated = weak.update(cx, |this, cx| {
                if this.copied_path.as_deref() == Some(target.as_str()) {
                    this.copied_path = None;
                    cx.notify();
                }
            });
        }));
    }

    /// Opens a file of the folder in the Code workspace of the innermost Project holding it,
    /// or in the Terminal's folder workspace when outside every Project.
    fn open_file(&mut self, rel_path: String, pin: bool, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        let on_open_file = Rc::clone(&self.on_open_file);
        run_core(
            cx,
            move |core| core.terminal_file_target(terminal_id, &folder, &rel_path),
            move |this, result, cx| match result {
                Ok(target) => {
                    if let Some(window) = cx.active_window() {
                        let _updated = window.update(cx, |_, window, cx| {
                            on_open_file(target, pin, window, cx);
                        });
                    }
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    /// Shows one entry of the folder, selected, in the file manager.
    fn reveal_entry(&mut self, rel_path: String, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        run_core(
            cx,
            move |core| core.reveal_terminal_entry(terminal_id, &folder, &rel_path),
            |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn reveal_folder(&mut self, cx: &mut Context<Self>) {
        let Some(terminal_id) = self.terminal_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.reveal_terminal_folder(terminal_id),
            |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn full_path(&self, rel_path: &str) -> PathBuf {
        let mut out = match &self.folder {
            Some(folder) => PathBuf::from(folder),
            None => PathBuf::new(),
        };
        for part in rel_path.split(['/', '\\']).filter(|s| !s.is_empty()) {
            out.push(part);
        }
        out
    }

    fn copy_entry_path(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let full = copied_path(self.folder.as_deref().unwrap_or_default(), rel_path);
        cx.write_to_clipboard(ClipboardItem::new_string(full));
        self.copied_path = Some(rel_path.to_string());
        cx.notify();
        let target = rel_path.to_string();
        self._copy_reset_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _updated = weak.update(cx, |this, cx| {
                if this.copied_path.as_deref() == Some(target.as_str()) {
                    this.copied_path = None;
                    cx.notify();
                }
            });
        }));
    }

    fn rebuild_flattened_rows(&mut self) {
        self.cached_rows.clear();
        let mut out = Vec::new();
        self.collect_rows("", 0, &mut out);
        self.cached_rows = out;
    }

    fn collect_rows(&self, dir: &str, depth: usize, out: &mut Vec<FlattenedRow>) {
        if self.new_file_input.is_some() && self.new_file_parent.as_deref() == Some(dir) {
            out.push(FlattenedRow {
                entry: FileEntry {
                    name: String::new(),
                    path: String::new(),
                    is_dir: false,
                },
                depth,
                kind: RowKind::PendingName,
            });
            self.push_name_problem_row(depth, out);
        }
        let Some(items) = self.entries.get(dir) else {
            return;
        };
        for entry in items {
            let path = entry.path.clone();
            let is_dir = entry.is_dir;
            out.push(FlattenedRow {
                entry: entry.clone(),
                depth,
                kind: RowKind::Entry,
            });
            if self.rename_input.is_some() && self.rename_target.as_deref() == Some(&path) {
                self.push_name_problem_row(depth, out);
            }
            if is_dir && self.expanded.contains(&path) {
                self.collect_rows(&path, depth + 1, out);
            }
        }
    }

    fn push_name_problem_row(&self, depth: usize, out: &mut Vec<FlattenedRow>) {
        if self.name_problem.is_some() {
            out.push(FlattenedRow {
                entry: FileEntry {
                    name: String::new(),
                    path: String::new(),
                    is_dir: false,
                },
                depth,
                kind: RowKind::NameProblem,
            });
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = &self.cached_rows;
        if rows.is_empty() {
            return;
        }
        let current_idx = self
            .selected_path
            .as_ref()
            .and_then(|sel| rows.iter().position(|r| &r.entry.path == sel))
            .unwrap_or(0);
        let next_idx = if delta < 0 {
            current_idx.saturating_sub(delta.unsigned_abs())
        } else {
            (current_idx + delta as usize).min(rows.len() - 1)
        };
        self.selected_path = Some(rows[next_idx].entry.path.clone());
        self.scroll_handle
            .scroll_to_item(next_idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn activate_selected(&mut self, pin: bool, cx: &mut Context<Self>) {
        let Some(selected) = self.selected_path.clone() else {
            return;
        };
        let Some(row) = self
            .cached_rows
            .iter()
            .find(|r| r.entry.path == selected)
            .cloned()
        else {
            return;
        };
        if row.entry.is_dir {
            self.toggle_dir(row.entry.path, cx);
        } else {
            self.open_file(row.entry.path, pin, cx);
        }
    }
}

impl Render for FilesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row_count = self.cached_rows.len();
        let theme = cx.theme();
        let has_folder = self.terminal_id.is_some() && self.folder.is_some();
        let folder_label = self
            .folder
            .as_deref()
            .map(readable_path)
            .unwrap_or_default();
        let folder_name = folder_label
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .unwrap_or(folder_label.as_str())
            .to_string();

        v_flex()
            .id("files-view")
            .test_support()
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if this.new_file_input.is_some() {
                    if ev.keystroke.key == "escape" {
                        this.cancel_new_file(cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                match ev.keystroke.key.as_str() {
                    "up" => {
                        this.move_selection(-1, cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        this.move_selection(1, cx);
                        cx.stop_propagation();
                    }
                    "enter" | "space" => {
                        this.activate_selected(ev.keystroke.key == "enter", cx);
                        cx.stop_propagation();
                    }
                    "right" => {
                        if let Some(sel) = this.selected_path.clone()
                            && this
                                .cached_rows
                                .iter()
                                .any(|r| r.entry.path == sel && r.entry.is_dir)
                            && !this.expanded.contains(&sel)
                        {
                            this.toggle_dir(sel, cx);
                        }
                        cx.stop_propagation();
                    }
                    "left" => {
                        if let Some(sel) = this.selected_path.clone()
                            && this.expanded.contains(&sel)
                        {
                            this.toggle_dir(sel, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .w_full()
                    .px_2()
                    .py_1p5()
                    .gap_1()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .id("files-folder")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .items_center()
                            .child(
                                Icon::new(IconName::FolderOpen)
                                    .size(px(14.0))
                                    .flex_shrink_0()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(if has_folder {
                                        folder_name
                                    } else {
                                        "Files".to_string()
                                    }),
                            )
                            .when(has_folder, |row| {
                                let full = folder_label.clone();
                                row.tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(full.clone())
                                        .build(window, cx)
                                })
                            }),
                    )
                    .when(has_folder, |this| {
                        this.child(
                            h_flex()
                                .gap_0p5()
                                .child(
                                    div().id("files-new-file").test_support().child(
                                        Button::new("files-new-file-btn")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Plus)
                                            .tooltip("New file")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.start_new_file(window, cx);
                                            })),
                                    ),
                                )
                                .child(
                                    Button::new("files-reveal-project")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::FolderOpen)
                                        .tooltip(reveal_label())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reveal_folder(cx);
                                        })),
                                ),
                        )
                    }),
            )
            .when_some(self.error.clone(), |this, err| {
                this.child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(err),
                )
            })
            .child(if self.terminal_id.is_none() && self.folder.is_none() {
                // With no Terminal the centre offers where to open one: no second empty message.
                div().flex_1().into_any_element()
            } else if !has_folder || (row_count == 0 && self.error.is_none()) {
                let (title, body) = if !has_folder {
                    ("Waiting for the terminal", "Files appear once the shell is ready.")
                } else if self.loading_dirs.contains("") {
                    ("Loading…", "")
                } else {
                    ("This folder is empty", "Files you create here appear right away.")
                };
                v_flex()
                    .id("files-empty")
                    .test_support()
                    .flex_1()
                    .p(px(12.0))
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child(title),
                    )
                    .when(!body.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .opacity(0.8)
                                .child(body),
                        )
                    })
                    .into_any_element()
            } else {
                let entity = cx.entity();
                div()
                    .id("files-tree")
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        uniform_list(
                            "files-tree-scroll",
                            row_count,
                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                let theme = cx.theme();
                                let palette = OxideTheme::read(cx).palette;
                                range
                                    .filter_map(|ix| this.cached_rows.get(ix).cloned())
                                    .map(|row| {
                                        if row.kind == RowKind::NameProblem {
                                            return name_problem_row(
                                                this.name_problem.clone().unwrap_or_default(),
                                                row.depth,
                                                theme,
                                            );
                                        }
                                        if row.kind == RowKind::PendingName {
                                            let input = this.new_file_input.as_ref();
                                            let typed_name = input
                                                .map(|input| input.read(cx).value().to_string())
                                                .unwrap_or_default();
                                            let icon_path = if this.new_file_is_dir {
                                                folder_icon_path(
                                                    typed_name.trim(),
                                                    false,
                                                    !palette.is_dark,
                                                )
                                            } else {
                                                file_icon_path(typed_name.trim(), !palette.is_dark)
                                            };
                                            return inline_name_row(
                                                "files-new-file-row",
                                                "files-new-file-input",
                                                input,
                                                icon_path,
                                                row.depth,
                                                theme,
                                            );
                                        }
                                        let path = row.entry.path.clone();
                                        let name = row.entry.name.clone();
                                        let is_dir = row.entry.is_dir;
                                        if this.rename_target.as_deref() == Some(path.as_str()) {
                                            let input = this.rename_input.as_ref();
                                            let typed_name = input
                                                .map(|input| input.read(cx).value().to_string())
                                                .unwrap_or_else(|| name.clone());
                                            let icon_path = if is_dir {
                                                folder_icon_path(
                                                    typed_name.trim(),
                                                    false,
                                                    !palette.is_dark,
                                                )
                                            } else {
                                                file_icon_path(typed_name.trim(), !palette.is_dark)
                                            };
                                            return inline_name_row(
                                                "files-rename-row",
                                                "files-rename-input",
                                                input,
                                                icon_path,
                                                row.depth,
                                                theme,
                                            );
                                        }
                                        let is_expanded = is_dir && this.expanded.contains(&path);
                                        let is_selected =
                                            this.selected_path.as_deref() == Some(path.as_str());
                                        let is_copied =
                                            this.copied_path.as_deref() == Some(path.as_str());
                                        let indent = px(8.0 + (row.depth as f32) * 14.0);
                                        let full_path = this.full_path(&path);
                                        let drag_payload = DraggedFilePath {
                                            full_path,
                                            label: SharedString::from(name.clone()),
                                            is_dir,
                                        };
                                        let row_id = SharedString::from(format!("file-row-{path}"));
                                        let copy_btn_id =
                                            SharedString::from(format!("file-copy-{path}"));
                                        let path_for_click = path.clone();
                                        let path_for_copy = path.clone();
                                        let path_for_ctx = path;
                                        let entity_ctx = entity.clone();

                                        h_flex()
                                            .id(row_id)
                                            .test_support()
                                            .w_full()
                                            .h_8()
                                            .pl(indent)
                                            .pr_1p5()
                                            .gap_1p5()
                                            .items_center()
                                            .justify_between()
                                            .rounded(theme.radius)
                                            .cursor_pointer()
                                            .when(is_selected, |el| el.bg(theme.list_active))
                                            .when(!is_selected, |el| {
                                                el.hover(|el| el.bg(theme.list_hover))
                                            })
                                            .active(|el| el.bg(palette.element_active))
                                            .on_drag(drag_payload, |drag, _, _, cx| {
                                                cx.new(|_| DraggedFileGhost {
                                                    label: drag.label.clone(),
                                                    is_dir: drag.is_dir,
                                                })
                                            })
                                            .on_click(cx.listener(
                                                move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                                                    this.focus_handle.focus(window, cx);
                                                    this.selected_path =
                                                        Some(path_for_click.clone());
                                                    if is_dir {
                                                        this.toggle_dir(path_for_click.clone(), cx);
                                                    } else {
                                                        let pin = ev.click_count() >= 2;
                                                        this.open_file(
                                                            path_for_click.clone(),
                                                            pin,
                                                            cx,
                                                        );
                                                    }
                                                    cx.notify();
                                                },
                                            ))
                                            .context_menu(move |menu, _, _| {
                                                let p_open = path_for_ctx.clone();
                                                let p_new_file = path_for_ctx.clone();
                                                let p_new_dir = path_for_ctx.clone();
                                                let p_rename = path_for_ctx.clone();
                                                let p_delete = path_for_ctx.clone();
                                                let p_copy = path_for_ctx.clone();
                                                let p_copy_rel = path_for_ctx.clone();
                                                let target_parent = if is_dir {
                                                    path_for_ctx.clone()
                                                } else {
                                                    path_for_ctx
                                                        .rsplit_once('/')
                                                        .map(|(p, _)| p.to_string())
                                                        .unwrap_or_default()
                                                };
                                                let target_parent_dir = target_parent.clone();
                                                let ent_open = entity_ctx.clone();
                                                let ent_new_file = entity_ctx.clone();
                                                let ent_new_dir = entity_ctx.clone();
                                                let ent_rename = entity_ctx.clone();
                                                let ent_delete = entity_ctx.clone();
                                                let ent_copy = entity_ctx.clone();
                                                let ent_copy_rel = entity_ctx.clone();
                                                let ent_reveal = entity_ctx.clone();
                                                let p_reveal = path_for_ctx.clone();
                                                menu.item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-open-{p_open}"
                                                    )),
                                                    if !is_dir {
                                                        "Open in Code"
                                                    } else if is_expanded {
                                                        "Collapse"
                                                    } else {
                                                        "Expand"
                                                    },
                                                    None,
                                                    true,
                                                    move |_, _, cx| {
                                                        ent_open.update(cx, |this, cx| {
                                                            if is_dir {
                                                                this.toggle_dir(
                                                                    p_open.clone(),
                                                                    cx,
                                                                );
                                                            } else {
                                                                this.open_file(
                                                                    p_open.clone(),
                                                                    true,
                                                                    cx,
                                                                );
                                                            }
                                                        });
                                                    },
                                                ))
                                                .item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-new-file-{p_new_file}"
                                                    )),
                                                    "New file…",
                                                    Some(IconName::Plus),
                                                    true,
                                                    move |_, window, cx| {
                                                        ent_new_file.update(cx, |this, cx| {
                                                            this.start_new_entry_in(
                                                                target_parent.clone(),
                                                                false,
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                    },
                                                ))
                                                .item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-new-folder-{p_new_dir}"
                                                    )),
                                                    "New folder…",
                                                    Some(IconName::Folder),
                                                    true,
                                                    move |_, window, cx| {
                                                        ent_new_dir.update(cx, |this, cx| {
                                                            this.start_new_entry_in(
                                                                target_parent_dir.clone(),
                                                                true,
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                    },
                                                ))
                                                .separator()
                                                .item(context_menu_item_lucide(
                                                    SharedString::from(format!(
                                                        "ctx-file-rename-{p_rename}"
                                                    )),
                                                    "Rename…",
                                                    LucideIcon::Pencil,
                                                    move |_, window, cx| {
                                                        ent_rename.update(cx, |this, cx| {
                                                            this.start_rename(
                                                                p_rename.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                    },
                                                ))
                                                .item(context_menu_item_lucide(
                                                    SharedString::from(format!(
                                                        "ctx-file-delete-{p_delete}"
                                                    )),
                                                    "Delete",
                                                    LucideIcon::Trash,
                                                    move |_, window, cx| {
                                                        ent_delete.update(cx, |this, cx| {
                                                            this.trash_entry(
                                                                p_delete.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                    },
                                                ))
                                                .separator()
                                                .item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-copy-{p_copy}"
                                                    )),
                                                    "Copy path",
                                                    Some(IconName::Copy),
                                                    true,
                                                    move |_, _, cx| {
                                                        ent_copy.update(cx, |this, cx| {
                                                            this.copy_entry_path(&p_copy, cx);
                                                        });
                                                    },
                                                ))
                                                .item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-copy-rel-{p_copy_rel}"
                                                    )),
                                                    "Copy relative path",
                                                    Some(IconName::Copy),
                                                    true,
                                                    move |_, _, cx| {
                                                        ent_copy_rel.update(cx, |this, cx| {
                                                            this.copy_relative_path(
                                                                &p_copy_rel,
                                                                cx,
                                                            );
                                                        });
                                                    },
                                                ))
                                                .item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-reveal-{path_for_ctx}"
                                                    )),
                                                    reveal_label(),
                                                    Some(IconName::ExternalLink),
                                                    true,
                                                    move |_, _, cx| {
                                                        ent_reveal.update(cx, |this, cx| {
                                                            this.reveal_entry(p_reveal.clone(), cx);
                                                        });
                                                    },
                                                ))
                                            })
                                            .occlude(true)
                                            .child(
                                                h_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap_1p5()
                                                    .items_center()
                                                    .child(if is_dir {
                                                        Icon::new(if is_expanded {
                                                            IconName::ChevronDown
                                                        } else {
                                                            IconName::ChevronRight
                                                        })
                                                        .xsmall()
                                                        .text_color(theme.muted_foreground)
                                                        .into_any_element()
                                                    } else {
                                                        div().w_3().into_any_element()
                                                    })
                                                    .child(
                                                        img(if is_dir {
                                                            folder_icon_path(
                                                                &name,
                                                                is_expanded,
                                                                !palette.is_dark,
                                                            )
                                                        } else {
                                                            file_icon_path(&name, !palette.is_dark)
                                                        })
                                                        .size_4()
                                                        .flex_none(),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_xs()
                                                            .text_color(theme.foreground)
                                                            .child(SharedString::from(name)),
                                                    ),
                                            )
                                            .when(is_selected, |el| {
                                                el.child(
                                                    Button::new(copy_btn_id)
                                                        .ghost()
                                                        .xsmall()
                                                        .icon(if is_copied {
                                                            IconName::Check
                                                        } else {
                                                            IconName::Copy
                                                        })
                                                        .tooltip(if is_copied {
                                                            "Copied!"
                                                        } else {
                                                            "Copy path"
                                                        })
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.copy_entry_path(&path_for_copy, cx);
                                                        })),
                                                )
                                            })
                                            .into_any_element()
                                    })
                                    .collect()
                            }),
                        )
                        .flex_1()
                        .h_full()
                        .p_1p5()
                        .track_scroll(&self.scroll_handle),
                    )
                    .child(Scrollbar::vertical(&self.scroll_handle))
                    .into_any_element()
            })
    }
}

/// Inline editable row for creating or renaming an entry in the tree.
fn inline_name_row(
    row_id: &'static str,
    input_id: &'static str,
    input: Option<&Entity<InputState>>,
    icon_path: SharedString,
    depth: usize,
    theme: &gpui_kit::component::Theme,
) -> gpui_kit::AnyElement {
    h_flex()
        .id(row_id)
        .w_full()
        .h_8()
        .pl(px(8.0 + (depth as f32) * 14.0))
        .pr_1p5()
        .gap_1p5()
        .items_center()
        .child(div().w_3())
        .child(img(icon_path).size_4().flex_none())
        .when_some(input, |row, input| {
            row.child(
                div()
                    .id(input_id)
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .px_1()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.ring)
                    .child(Input::new(input).xsmall().appearance(false)),
            )
        })
        .into_any_element()
}

/// The sentence under a name field saying why the typed name cannot be used, aligned with the
/// field's text.
fn name_problem_row(
    problem: String,
    depth: usize,
    theme: &gpui_kit::component::Theme,
) -> gpui_kit::AnyElement {
    h_flex()
        .id("files-name-problem")
        .test_support()
        .w_full()
        .h_8()
        .pl(px(8.0 + (depth as f32) * 14.0) + NAME_FIELD_TEXT_INSET)
        .pr(space::SM)
        .items_start()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(text::XS)
                .line_height(text::XS)
                .line_clamp(2)
                .text_color(theme.danger)
                .child(problem),
        )
        .into_any_element()
}

/// From a row's indent to the text of its name field: the chevron slot, the icon and their gaps.
const NAME_FIELD_TEXT_INSET: Pixels = px(12.0 + 6.0 + 16.0 + 6.0 + 4.0);

fn parent_of(rel_path: &str) -> String {
    rel_path
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_string())
        .unwrap_or_default()
}

/// Where trashed items go, in the words of this OS.
fn trash_name() -> &'static str {
    if cfg!(windows) {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

struct FileTrashedNotification;

/// "Moved "name" to the Trash", with Undo where the OS can put it back.
fn trashed_notification(
    name: &str,
    trashed: TrashedItem,
    view: gpui_kit::WeakEntity<FilesView>,
) -> Notification {
    let note = Notification::new()
        .id1::<FileTrashedNotification>(SharedString::from(
            trashed.original().to_string_lossy().into_owned(),
        ))
        .message(format!(
            "Moved \u{201c}{name}\u{201d} to the {}.",
            trash_name()
        ));
    if !trashed.can_restore() {
        return note;
    }
    note.action(move |_, _, cx| {
        let view = view.clone();
        let trashed = trashed.clone();
        Button::new("files-trashed-undo")
            .label("Undo")
            .on_click(cx.listener(move |note, _, window, cx| {
                note.dismiss(window, cx);
                // Restoring pushes a notification, while this one is being updated right now.
                let view = view.clone();
                let trashed = trashed.clone();
                window.defer(cx, move |window, cx| {
                    let _restored = view.update(cx, |this, cx| {
                        this.restore_entry(trashed, window, cx);
                    });
                });
            }))
    })
}

/// Why an entry could not be moved to the Trash; it stays where it was.
fn trash_failed_notification(name: &str, reason: &str) -> Notification {
    let message: SharedString = reason.to_string().into();
    Notification::new()
        .with_type(NotificationType::Error)
        .title(format!(
            "Couldn\u{2019}t move \u{201c}{name}\u{201d} to the {}",
            trash_name()
        ))
        .content(move |_, _, _| {
            div()
                .id("files-trash-failed")
                .test_support()
                .text_sm()
                .child(message.clone())
                .into_any_element()
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::storage::UiStorage;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, Bounds, TestAppContext, WindowBounds, WindowOptions, size};
    use oxide_core::{Core, ShellKind, TerminalSettings};
    use std::future::Future as _;
    use std::sync::Arc;

    struct Setup {
        _temp: tempfile::TempDir,
        core: Arc<Core>,
        home: PathBuf,
        terminal: u32,
        handle: AnyWindowHandle,
        view: Entity<FilesView>,
    }

    /// A Files view on a real shell in a synthetic home holding `files`.
    fn setup(cx: &mut TestAppContext, files: &[&str]) -> Setup {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("user");
        std::fs::create_dir_all(&home).unwrap();
        let home = home.canonicalize().unwrap();
        for name in files {
            std::fs::write(home.join(name), "synthetic").unwrap();
        }
        let core = Arc::new(Core::open_with_user_home(temp.path().join("oxide"), &home).unwrap());
        core.set_terminal_settings(TerminalSettings {
            shell: ShellKind::Bash,
            load_user_config: false,
        })
        .unwrap();
        let terminal = core.start_block_terminal(None).unwrap().id;
        let output = core.subscribe_terminal(terminal).unwrap();
        core.run_terminal_block(terminal, &format!("cd '{}'", home.display()), "ready")
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut seen = String::new();
        while !seen.contains("ready;end;") {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let chunk = output.recv_timeout(left).expect("the shell answers");
            seen.push_str(&String::from_utf8_lossy(&chunk));
        }
        let folder = core.terminal_place(terminal).unwrap().folder;

        let task = cx.update(|cx| {
            crate::init_app(&core, UiStorage::in_memory(), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(640.), px(480.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|cx| FilesView::new(Rc::new(|_, _, _, _| {}), cx)),
            )
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        let (handle, view) = match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(res) => res.expect("open window"),
            std::task::Poll::Pending => panic!("open_window task did not finish"),
        };
        cx.update(|cx| {
            view.update(cx, |v, cx| {
                v.set_terminal(Some(terminal), Some(folder), false, cx)
            });
        });
        cx.run_until_parked();
        Setup {
            _temp: temp,
            core,
            home,
            terminal,
            handle,
            view,
        }
    }

    fn listed(cx: &mut TestAppContext, view: &Entity<FilesView>) -> Vec<String> {
        cx.update(|cx| {
            view.read(cx)
                .entries
                .get("")
                .map(|entries| entries.iter().map(|e| e.name.clone()).collect())
                .unwrap_or_default()
        })
    }

    fn unique(name: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("oxide-files-test-{}-{nanos}-{name}", std::process::id())
    }

    #[gpui_kit::test]
    fn moving_down_past_the_last_visible_row_keeps_the_selection_in_view(cx: &mut TestAppContext) {
        if cfg!(windows) {
            return;
        }
        let names: Vec<String> = (0..40).map(|i| format!("item-{i:02}.txt")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let s = setup(cx, &refs);
        let last = names.last().unwrap().clone();

        cx.update_window(s.handle, |_, window, cx| {
            s.view.update(cx, |v, cx| v.focus(window, cx));
            window.render_frame(cx);
            assert!(
                window.try_find(format!("file-row-{last}")).is_none(),
                "the last row starts out of view"
            );
            for _ in 0..names.len() {
                window.press("down", cx);
            }
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(s.handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                s.view.read(cx).selected_path.as_deref(),
                Some(last.as_str())
            );
            let tree = window.find("files-tree").bounds();
            let row = window
                .try_find(format!("file-row-{last}"))
                .expect("the selected row is rendered")
                .bounds();
            assert!(
                row.top() >= tree.top() && row.bottom() <= tree.bottom(),
                "the selected row {row:?} is fully inside the tree {tree:?}"
            );
        })
        .unwrap();
        s.core.close_terminal(s.terminal).unwrap();
    }

    #[gpui_kit::test]
    fn an_existing_name_is_explained_under_the_field_until_it_is_fixed(cx: &mut TestAppContext) {
        if cfg!(windows) {
            return;
        }
        let s = setup(cx, &["todo.md"]);
        let problem = |cx: &mut TestAppContext| {
            cx.update_window(s.handle, |_, window, cx| {
                window.render_frame(cx);
                window
                    .try_find("files-name-problem")
                    .map(|_| s.view.read(cx).name_problem.clone().unwrap_or_default())
            })
            .unwrap()
        };

        cx.update_window(s.handle, |_, window, cx| {
            s.view.update(cx, |v, cx| v.start_new_file(window, cx));
            window.render_frame(cx);
            window.input("todo.md", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            problem(cx).as_deref(),
            Some("\u{201c}todo.md\u{201d} already exists in this folder.")
        );

        cx.update_window(s.handle, |_, window, cx| window.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
        assert!(
            cx.update(|cx| s.view.read(cx).new_file_input.is_some()),
            "Enter keeps the field open while the name cannot be used"
        );

        cx.update_window(s.handle, |_, window, cx| window.input("x", cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(problem(cx), None, "the message goes once the name is fixed");

        cx.update_window(s.handle, |_, window, cx| window.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
        assert!(s.home.join("todo.mdx").is_file());
        s.core.close_terminal(s.terminal).unwrap();
    }

    #[gpui_kit::test]
    fn lists_numbered_names_in_natural_order(cx: &mut TestAppContext) {
        if cfg!(windows) {
            return;
        }
        let s = setup(cx, &["note-10.md", "Note-3.md", "note-2.md"]);
        assert_eq!(
            listed(cx, &s.view),
            ["note-2.md", "Note-3.md", "note-10.md"]
        );
        s.core.close_terminal(s.terminal).unwrap();
    }

    #[gpui_kit::test]
    fn delete_moves_the_file_to_the_trash_and_undo_brings_it_back(cx: &mut TestAppContext) {
        if cfg!(windows) {
            return;
        }
        let name = unique("draft.txt");
        let s = setup(cx, &[&name]);
        assert_eq!(listed(cx, &s.view), std::slice::from_ref(&name));

        cx.update_window(s.handle, |_, window, cx| {
            s.view
                .update(cx, |v, cx| v.trash_entry(name.clone(), window, cx));
        })
        .unwrap();
        cx.run_until_parked();

        assert!(!s.home.join(&name).exists(), "the file left its folder");
        assert!(
            listed(cx, &s.view).is_empty(),
            "the list no longer shows it"
        );
        cx.update_window(s.handle, |_, window, cx| {
            assert_eq!(window.notifications(cx).len(), 1, "one notification");
            window.render_frame(cx);
            window.click("files-trashed-undo", cx);
        })
        .unwrap();
        cx.run_until_parked();

        assert_eq!(
            std::fs::read_to_string(s.home.join(&name)).unwrap(),
            "synthetic",
            "Undo put the file back"
        );
        assert_eq!(listed(cx, &s.view), [name], "the list shows it again");
        s.core.close_terminal(s.terminal).unwrap();
    }

    #[gpui_kit::test]
    fn a_delete_that_fails_says_why_and_leaves_the_list_alone(cx: &mut TestAppContext) {
        if cfg!(windows) {
            return;
        }
        let name = unique("kept.txt");
        let s = setup(cx, &[&name]);

        cx.update_window(s.handle, |_, window, cx| {
            s.view.update(cx, |v, cx| {
                v.trash_entry("../outside.txt".into(), window, cx)
            });
        })
        .unwrap();
        cx.run_until_parked();

        assert!(s.home.join(&name).exists());
        assert_eq!(listed(cx, &s.view), [name]);
        cx.update_window(s.handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.notifications(cx).len(), 1, "the failure is reported");
            assert!(
                window.try_find("files-trashed-undo").is_none(),
                "a failure offers no Undo"
            );
            assert!(window.try_find("files-trash-failed").is_some());
        })
        .unwrap();
        s.core.close_terminal(s.terminal).unwrap();
    }
}
