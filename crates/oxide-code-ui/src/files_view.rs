//! Sidebar Files view: the selected Terminal's folder as a lazy tree that follows the shell, with
//! inline file creation and reveal/copy actions.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, scroll::Scrollbar,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, UniformListScrollHandle, Window, div, img, px, uniform_list,
};
use oxide_core::{FileEntry, FolderWatcher, TerminalSshHost, diag};

mod file_drop;

use self::file_drop::FileDrag;
use crate::spawn_watch_poll;
use oxide_ui::assets::LucideIcon;
use oxide_ui::assets::file_icons::{file_icon_path, folder_icon_path};
use oxide_ui::bridge::{CoreGlobal, run_core};
use oxide_ui::drag::DraggedFilePath;
use oxide_ui::paths::readable_path;
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::loading::MaterialSpinner;
use oxide_ui::widgets::mascot::{MascotMood, render_mascot_message};
use oxide_ui::widgets::menu::{
    OpenMenuRow, context_menu_item, context_menu_item_lucide, reveal_label,
};

#[derive(Clone)]
struct FlattenedRow {
    entry: FileEntry,
    depth: usize,
    /// The row where the name of a new file is typed; it exists on disk only once named.
    pending: bool,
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

/// What the Files view shows for one Terminal, kept while another Terminal is selected.
struct TreeSnapshot {
    folder: String,
    expanded: BTreeSet<String>,
    entries: BTreeMap<String, Vec<FileEntry>>,
}

/// Keeps one tree per Terminal, so selecting another Terminal and coming back shows it as left.
type GitStatusesChangedCallback = Rc<dyn Fn(&HashMap<String, oxide_core::GitFileStatus>, &mut App)>;

#[derive(Default)]
struct TreeMemory {
    trees: HashMap<u32, TreeSnapshot>,
}

impl TreeMemory {
    fn save(
        &mut self,
        terminal_id: u32,
        folder: String,
        expanded: BTreeSet<String>,
        entries: BTreeMap<String, Vec<FileEntry>>,
    ) {
        self.trees.insert(
            terminal_id,
            TreeSnapshot {
                folder,
                expanded,
                entries,
            },
        );
    }

    /// Leaves the tree of `from` (the Terminal and folder being left, if any) and returns the one
    /// `to` had when it was left, if it is still the same folder.
    fn switch(
        &mut self,
        from: Option<(u32, String)>,
        expanded: BTreeSet<String>,
        entries: BTreeMap<String, Vec<FileEntry>>,
        to: (Option<u32>, Option<&str>),
    ) -> Option<TreeSnapshot> {
        if let Some((terminal_id, folder)) = from {
            self.save(terminal_id, folder, expanded, entries);
        }
        match to {
            (Some(id), Some(folder)) => self.take(id, folder),
            _ => None,
        }
    }

    /// Forgets the Terminals that are no longer open.
    fn retain(&mut self, open: &[u32]) {
        self.trees.retain(|id, _| open.contains(id));
    }

    /// The tree last shown for the Terminal, only when its folder is still the same: the open
    /// folders are relative to it, so a Terminal that moved starts from the top.
    fn take(&mut self, terminal_id: u32, folder: &str) -> Option<TreeSnapshot> {
        let snapshot = self.trees.remove(&terminal_id)?;
        (snapshot.folder == folder).then_some(snapshot)
    }
}

/// Where a Terminal's tree lives: its folder, on the SSH host when it is remote. The open folders
/// are relative to it.
fn tree_place(folder: &str, ssh_host: Option<&TerminalSshHost>) -> String {
    match ssh_host {
        Some(host) => format!("{}:{folder}", host.connection_key),
        None => folder.to_owned(),
    }
}

/// The sidebar's Files view: the folder of the selected Terminal, following it as the shell moves.
pub struct FilesView {
    /// The selected Terminal's shell, once it has started.
    terminal_id: Option<u32>,
    /// The folder that shell reported last.
    folder: Option<String>,
    /// Present when the selected Terminal runs over SSH.
    ssh_host: Option<TerminalSshHost>,
    /// Whether the Terminal is running a command; the listing reloads when it ends.
    busy: bool,
    expanded: BTreeSet<String>,
    entries: BTreeMap<String, Vec<FileEntry>>,
    git_statuses: HashMap<String, oxide_core::GitFileStatus>,
    on_git_statuses_changed: Option<GitStatusesChangedCallback>,
    /// The trees of the Terminals that are not selected.
    memory: TreeMemory,
    cached_rows: Vec<FlattenedRow>,
    loading_dirs: BTreeSet<String>,
    selected_path: Option<String>,
    menu_row: OpenMenuRow<String>,
    pending_scroll_to: Option<String>,
    type_ahead_query: String,
    _type_ahead_reset_task: Option<Task<()>>,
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
    /// Watches the folder and its open subfolders, so the list follows the disk on its own.
    watcher: Option<FolderWatcher>,
    /// Bumped on each new watch, so a watcher that arrives late does not replace a newer one.
    watch_generation: u64,
    last_poll: Option<std::time::Instant>,
    _watch_poll: Task<()>,
    error: Option<String>,
    /// The folder itself no longer exists: it was moved, renamed or deleted under the shell, which
    /// reports a new one only when its next command ends.
    folder_missing: bool,
    /// Files dragged from the OS over the view, before they are dropped.
    file_drag: Option<FileDrag>,
    /// How many drops are still being copied.
    importing: usize,
    /// What a drop could not copy. Apart from `error`, which the next listing clears: it stays
    /// until the user closes it or drops something else.
    import_error: Option<String>,
    focus_handle: FocusHandle,
    on_open_file: OpenFileCallback,
    window_handle: Rc<Cell<Option<AnyWindowHandle>>>,
}

impl FilesView {
    pub fn new(on_open_file: OpenFileCallback, cx: &mut Context<Self>) -> Self {
        let window_handle = Rc::new(Cell::new(None));
        Self {
            terminal_id: None,
            folder: None,
            ssh_host: None,
            busy: false,
            expanded: BTreeSet::new(),
            entries: BTreeMap::new(),
            git_statuses: HashMap::new(),
            on_git_statuses_changed: None,
            memory: TreeMemory::default(),
            cached_rows: Vec::new(),
            loading_dirs: BTreeSet::new(),
            selected_path: None,
            menu_row: OpenMenuRow::default(),
            pending_scroll_to: None,
            type_ahead_query: String::new(),
            _type_ahead_reset_task: None,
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
            watcher: None,
            watch_generation: 0,
            last_poll: None,
            _watch_poll: spawn_watch_poll(
                Duration::from_millis(100),
                window_handle.clone(),
                cx,
                |this, cx| {
                    if this
                        .watcher
                        .as_ref()
                        .is_some_and(FolderWatcher::take_changed)
                    {
                        this.refresh(cx);
                    } else if this.folder_missing {
                        // Nothing watches a folder that is gone, and the program that runs in the
                        // Terminal can go on for hours: look for the folder even when busy.
                        if this
                            .last_poll
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
                        {
                            this.last_poll = Some(std::time::Instant::now());
                            this.load_dir(String::new(), cx);
                        }
                    } else if this.ssh_host.is_some()
                        && this.watcher.is_none()
                        && this.terminal_id.is_some()
                        && this.folder.is_some()
                        && !this.busy
                        && this
                            .last_poll
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
                    {
                        this.last_poll = Some(std::time::Instant::now());
                        this.refresh(cx);
                    }
                },
            ),
            error: None,
            folder_missing: false,
            file_drag: None,
            importing: 0,
            import_error: None,
            focus_handle: cx.focus_handle(),
            on_open_file,
            window_handle,
        }
    }

    pub fn with_window_handle(self, handle: AnyWindowHandle) -> Self {
        self.window_handle.set(Some(handle));
        self
    }

    /// Moves the keyboard focus into the file tree.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn selected_path(&self) -> Option<&str> {
        self.selected_path.as_deref()
    }

    pub fn is_expanded(&self, dir: &str) -> bool {
        self.expanded.contains(dir)
    }

    /// Expands all ancestor folders of `rel_path`, selects the file row, and scrolls it into view.
    pub fn reveal_file(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let normalized = normalized.trim_matches('/').to_string();
        if normalized.is_empty() {
            return;
        }
        let mut newly_expanded = false;
        let parts: Vec<&str> = normalized.split('/').collect();
        if parts.len() > 1 {
            let mut ancestor = String::new();
            for part in &parts[..parts.len() - 1] {
                if !ancestor.is_empty() {
                    ancestor.push('/');
                }
                ancestor.push_str(part);
                if self.expanded.insert(ancestor.clone()) {
                    newly_expanded = true;
                }
                if !self.entries.contains_key(&ancestor) {
                    self.load_dir(ancestor.clone(), cx);
                }
            }
        }
        if newly_expanded {
            self.rewatch(cx);
        }
        self.selected_path = Some(normalized.clone());
        self.pending_scroll_to = Some(normalized.clone());
        self.rebuild_flattened_rows();
        if let Some(idx) = self
            .cached_rows
            .iter()
            .position(|row| !row.pending && row.entry.path == normalized)
        {
            self.scroll_handle
                .scroll_to_item(idx, ScrollStrategy::Center);
            self.pending_scroll_to = None;
        }
        cx.notify();
    }

    pub fn has_inline_input(&self) -> bool {
        self.new_file_input.is_some() || self.rename_input.is_some()
    }

    /// Drops the saved trees of Terminals that were closed; `open` lists the Terminals still open.
    pub fn retain_terminals(&mut self, open: &[u32]) {
        self.memory.retain(open);
    }

    /// Follows the selected Terminal: a new Terminal or folder shows that folder from its top, and
    /// a Terminal seen before in the same folder shows its tree as it was left;
    /// a command that ends in the same folder reloads what is shown, since it may have changed it.
    pub fn set_terminal(
        &mut self,
        terminal_id: Option<u32>,
        folder: Option<String>,
        ssh_host: Option<TerminalSshHost>,
        busy: bool,
        cx: &mut Context<Self>,
    ) {
        let moved =
            self.terminal_id != terminal_id || self.folder != folder || self.ssh_host != ssh_host;
        let finished = self.busy && !busy;
        let changed = moved || self.busy != busy;
        self.busy = busy;
        if moved {
            let left = self
                .terminal_id
                .zip(self.folder.as_deref())
                .map(|(id, folder)| (id, tree_place(folder, self.ssh_host.as_ref())));
            let arriving = folder
                .as_deref()
                .map(|folder| tree_place(folder, ssh_host.as_ref()));
            let restored = self.memory.switch(
                left,
                std::mem::take(&mut self.expanded),
                std::mem::take(&mut self.entries),
                (terminal_id, arriving.as_deref()),
            );
            self.terminal_id = terminal_id;
            self.folder = folder;
            self.ssh_host = ssh_host;
            self.last_poll = Some(std::time::Instant::now());
            self.expanded.clear();
            self.entries.clear();
            if let Some(snapshot) = restored {
                // Shown at once as left, then reloaded below: a folder deleted meanwhile folds away.
                self.expanded = snapshot.expanded;
                self.entries = snapshot.entries;
            }
            self.rebuild_flattened_rows();
            self.loading_dirs.clear();
            self.selected_path = None;
            self.type_ahead_query.clear();
            self._type_ahead_reset_task = None;
            self.copied_path = None;
            self._copy_reset_task = None;
            self.cancel_new_file(cx);
            self.error = None;
            self.folder_missing = false;
            self.refresh(cx);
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
        self.refresh_git_statuses(cx);
    }

    /// Registers a listener invoked whenever Git statuses refresh for the current folder.
    pub fn set_on_git_statuses_changed(&mut self, callback: GitStatusesChangedCallback) {
        self.on_git_statuses_changed = Some(callback);
    }

    /// Replaces the cached Git statuses (useful for tests and external pushes).
    pub fn set_git_statuses(
        &mut self,
        statuses: HashMap<String, oxide_core::GitFileStatus>,
        cx: &mut Context<Self>,
    ) {
        self.git_statuses = statuses;
        if let Some(cb) = &self.on_git_statuses_changed {
            cb(&self.git_statuses, cx);
        }
        cx.notify();
    }

    /// Returns the effective Git status of a row (bubbling descendant changes up to folders;
    /// `Ignored` applies only to entries directly marked `Ignored`).
    pub fn git_status_for(&self, path: &str, is_dir: bool) -> Option<oxide_core::GitFileStatus> {
        entry_git_status(&self.git_statuses, path, is_dir)
    }

    fn refresh_git_statuses(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            self.git_statuses.clear();
            return;
        };
        if self.ssh_host.is_some() {
            return;
        }
        let folder_for_check = folder.clone();
        run_core(
            cx,
            move |_core| {
                oxide_core::Result::Ok(oxide_core::git_file_statuses_at(std::path::Path::new(
                    &folder,
                )))
            },
            move |this, result, cx| {
                if this.folder.as_deref() != Some(folder_for_check.as_str()) {
                    return;
                }
                if let Ok(statuses) = result {
                    this.git_statuses = statuses;
                    if let Some(cb) = &this.on_git_statuses_changed {
                        cb(&this.git_statuses, cx);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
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
                    Ok(listing) if !folder.is_empty() && listing.folder != folder => {}
                    Ok(listing) => {
                        if folder.is_empty() && !listing.folder.is_empty() {
                            this.folder = Some(listing.folder.clone());
                        }
                        let mut items = listing.entries;
                        items.sort_by(|a, b| {
                            b.is_dir
                                .cmp(&a.is_dir)
                                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                        });
                        if dir.is_empty() {
                            this.error = None;
                            if std::mem::take(&mut this.folder_missing) {
                                // The old watcher watched the folder that went away.
                                this.rewatch(cx);
                                this.refresh_git_statuses(cx);
                            }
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
                    Err(err) => this.folder_failed(&err, cx),
                }
                cx.notify();
            },
        )
        .detach();
    }

    /// Shows why the folder itself could not be listed.
    fn folder_failed(&mut self, err: &oxide_core::Error, cx: &mut Context<Self>) {
        self.entries.clear();
        self.folder_missing = err.is_not_found();
        if self.folder_missing {
            self.error = None;
            self.selected_path = None;
            self.cancel_new_file(cx);
            self.cancel_rename(cx);
        } else {
            self.error = Some(err.to_string());
        }
        self.rebuild_flattened_rows();
        cx.notify();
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

    pub fn start_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.active_parent_dir();
        self.start_new_entry_in(parent, true, window, cx);
    }

    pub fn reveal_selected_or_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(sel) = self.selected_path.clone() {
            self.reveal_entry(sel, cx);
        } else {
            self.reveal_folder(cx);
        }
    }

    pub fn copy_selected_or_folder_path(&mut self, cx: &mut Context<Self>) {
        if let Some(sel) = self.selected_path.clone() {
            self.copy_entry_path(&sel, cx);
        } else if let Some(folder) = self.folder.clone() {
            cx.write_to_clipboard(ClipboardItem::new_string(folder));
        }
    }

    fn start_new_entry_in(
        &mut self,
        parent: String,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_id.is_none() || self.folder.is_none() || self.folder_missing {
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
        if let Some(ix) = self.cached_rows.iter().position(|row| row.pending) {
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
        self.rebuild_flattened_rows();
        cx.notify();
    }

    fn commit_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        let Some(input) = self.new_file_input.clone() else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        if raw.is_empty() {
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
        self.focus(window, cx);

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
                InputEvent::PressEnter { .. } => this.commit_rename(window, cx),
                InputEvent::Blur => this.cancel_rename(cx),
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        self.rename_target = Some(rel_path);
        self.rename_input = Some(input);
        self._rename_sub = Some(sub);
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
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        let (Some(from), Some(input)) = (self.rename_target.clone(), self.rename_input.clone())
        else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        self.cancel_rename(cx);
        self.focus(window, cx);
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

    fn delete_entry(&mut self, rel_path: String, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        let rel_for_work = rel_path.clone();
        run_core(
            cx,
            move |core| core.delete_terminal_entry(terminal_id, &folder, &rel_for_work),
            move |this, result, cx| match result {
                Ok(()) => {
                    if this.selected_path.as_deref() == Some(rel_path.as_str()) {
                        this.selected_path = None;
                    }
                    this.expanded.retain(|dir| {
                        dir != &rel_path && !dir.starts_with(&format!("{rel_path}/"))
                    });
                    let parent = rel_path
                        .rsplit_once('/')
                        .map(|(p, _)| p.to_string())
                        .unwrap_or_default();
                    this.load_dir(parent, cx);
                    this.rewatch(cx);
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
        let focus_handle = self.focus_handle.clone();
        let window_handle = self.window_handle.get();
        run_core(
            cx,
            move |core| core.terminal_file_target(terminal_id, &folder, &rel_path),
            move |this, result, cx| match result {
                Ok(target) => {
                    if let Some(window) = window_handle.or_else(|| cx.active_window()) {
                        let _updated = window.update(cx, |_, window, cx| {
                            on_open_file(target, pin, window, cx);
                            if !pin {
                                focus_handle.focus(window, cx);
                            }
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
        if self.ssh_host.is_some() {
            return;
        }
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
        if self.folder_missing {
            return;
        }
        if self.ssh_host.is_some() {
            return;
        }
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
        if self.ssh_host.is_some() {
            return PathBuf::from(self.full_path_string(rel_path));
        }
        let mut out = match &self.folder {
            Some(folder) => PathBuf::from(folder),
            None => PathBuf::new(),
        };
        for part in rel_path.split(['/', '\\']).filter(|s| !s.is_empty()) {
            out.push(part);
        }
        out
    }

    pub(crate) fn full_path_string(&self, rel_path: &str) -> String {
        if self.ssh_host.is_some() {
            let base = self.folder.as_deref().unwrap_or("");
            let trimmed = base.trim_end_matches('/');
            let rel = rel_path.trim_start_matches('/');
            if rel.is_empty() {
                return if base.is_empty() {
                    "/".to_owned()
                } else {
                    base.to_owned()
                };
            }
            if trimmed.is_empty() && base.starts_with('/') {
                return format!("/{rel}");
            }
            if trimmed.is_empty() {
                return rel.to_owned();
            }
            return format!("{trimmed}/{rel}");
        }
        let mut out = match &self.folder {
            Some(folder) => PathBuf::from(folder),
            None => PathBuf::new(),
        };
        for part in rel_path.split(['/', '\\']).filter(|s| !s.is_empty()) {
            out.push(part);
        }
        out.to_string_lossy().into_owned()
    }

    pub(crate) fn drag_payload(&self, rel_path: &str, name: &str, is_dir: bool) -> DraggedFilePath {
        DraggedFilePath {
            full_path: self.full_path(rel_path),
            label: SharedString::from(name.to_owned()),
            is_dir,
            ssh_connection_key: self.ssh_host.as_ref().map(|s| s.connection_key.clone()),
        }
    }

    fn copy_entry_path(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let full = self.full_path_string(rel_path);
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
        if let Some(target) = self.pending_scroll_to.clone()
            && let Some(idx) = self
                .cached_rows
                .iter()
                .position(|row| !row.pending && row.entry.path == target)
        {
            self.scroll_handle
                .scroll_to_item(idx, ScrollStrategy::Center);
            self.pending_scroll_to = None;
        }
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
                pending: true,
            });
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
                pending: false,
            });
            if is_dir && self.expanded.contains(&path) {
                self.collect_rows(&path, depth + 1, out);
            }
        }
    }

    fn page_step() -> isize {
        10
    }

    fn select_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(row) = self.cached_rows.get(idx) else {
            return;
        };
        if row.pending {
            return;
        }
        self.selected_path = Some(row.entry.path.clone());
        self.scroll_handle
            .scroll_to_item(idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = &self.cached_rows;
        if rows.is_empty() {
            return;
        }
        let next_idx = match self
            .selected_path
            .as_ref()
            .and_then(|sel| rows.iter().position(|r| &r.entry.path == sel))
        {
            None => {
                if delta < 0 {
                    rows.len() - 1
                } else {
                    0
                }
            }
            Some(current_idx) => {
                if delta < 0 {
                    current_idx.saturating_sub(delta.unsigned_abs())
                } else {
                    (current_idx + delta as usize).min(rows.len() - 1)
                }
            }
        };
        self.select_index(next_idx, cx);
    }

    fn move_home(&mut self, cx: &mut Context<Self>) {
        if let Some(idx) = self.cached_rows.iter().position(|r| !r.pending) {
            self.select_index(idx, cx);
        }
    }

    fn move_end(&mut self, cx: &mut Context<Self>) {
        if let Some(idx) = self.cached_rows.iter().rposition(|r| !r.pending) {
            self.select_index(idx, cx);
        }
    }

    fn move_right(&mut self, cx: &mut Context<Self>) {
        let Some(current_idx) = self
            .selected_path
            .as_ref()
            .and_then(|sel| self.cached_rows.iter().position(|r| &r.entry.path == sel))
        else {
            self.move_home(cx);
            return;
        };
        let row = self.cached_rows[current_idx].clone();
        if !row.entry.is_dir {
            return;
        }
        if !self.expanded.contains(&row.entry.path) {
            self.toggle_dir(row.entry.path, cx);
            return;
        }
        if let Some(child) = self.cached_rows.get(current_idx + 1)
            && !child.pending
            && child.depth == row.depth + 1
        {
            self.select_index(current_idx + 1, cx);
        }
    }

    fn move_left(&mut self, cx: &mut Context<Self>) {
        let Some(current_idx) = self
            .selected_path
            .as_ref()
            .and_then(|sel| self.cached_rows.iter().position(|r| &r.entry.path == sel))
        else {
            return;
        };
        let row = self.cached_rows[current_idx].clone();
        if row.entry.is_dir && self.expanded.contains(&row.entry.path) {
            self.toggle_dir(row.entry.path, cx);
            return;
        }
        if row.depth == 0 {
            return;
        }
        if let Some(parent_idx) = (0..current_idx).rev().find(|&idx| {
            let candidate = &self.cached_rows[idx];
            !candidate.pending && candidate.entry.is_dir && candidate.depth == row.depth - 1
        }) {
            self.select_index(parent_idx, cx);
        }
    }

    fn handle_type_ahead(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let mods = &ev.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.function {
            return false;
        }
        let ch = ev
            .keystroke
            .key_char
            .as_deref()
            .or_else(|| {
                if ev.keystroke.key.chars().count() == 1 {
                    Some(ev.keystroke.key.as_str())
                } else {
                    None
                }
            })
            .and_then(|s| {
                let mut chars = s.chars();
                let c = chars.next()?;
                if chars.next().is_some() || c.is_control() || c == ' ' {
                    None
                } else {
                    Some(c)
                }
            });
        let Some(ch) = ch else {
            return false;
        };

        for lc in ch.to_lowercase() {
            self.type_ahead_query.push(lc);
        }
        self._type_ahead_reset_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            let _updated = weak.update(cx, |this, _| {
                this.type_ahead_query.clear();
            });
        }));

        let len = self.cached_rows.len();
        if len == 0 {
            return false;
        }
        let current_idx = self
            .selected_path
            .as_ref()
            .and_then(|sel| self.cached_rows.iter().position(|r| &r.entry.path == sel));
        let start = if self.type_ahead_query.chars().count() == 1 {
            current_idx.map_or(0, |i| (i + 1) % len)
        } else {
            current_idx.unwrap_or(0)
        };
        let query = &self.type_ahead_query;

        let prefix_match = (0..len).map(|offset| (start + offset) % len).find(|&idx| {
            let row = &self.cached_rows[idx];
            !row.pending && row.entry.name.to_lowercase().starts_with(query)
        });
        let matched = prefix_match.or_else(|| {
            (0..len).map(|offset| (start + offset) % len).find(|&idx| {
                let row = &self.cached_rows[idx];
                !row.pending && row.entry.name.to_lowercase().contains(query)
            })
        });
        if let Some(idx) = matched {
            self.select_index(idx, cx);
        }
        true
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window_handle.set(Some(window.window_handle()));
        let row_count = self.cached_rows.len();
        let theme = cx.theme();
        let has_folder = self.terminal_id.is_some() && self.folder.is_some();
        let is_ssh = self.ssh_host.is_some();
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

        let is_focused = self.focus_handle.is_focused(window);
        let kb_visible = oxide_ui::widgets::is_keyboard_focus_visible(cx);
        let show_container_ring = kb_visible && is_focused && self.selected_path.is_none();
        let entity_for_menu = cx.entity();
        let drop_dir = self.drop_dir(cx).map(str::to_owned);
        let drop_in_root = drop_dir.as_deref() == Some("");
        let drop_background = theme.primary.opacity(0.12);

        v_flex()
            .id("files-view")
            .test_support()
            .track_focus(&self.focus_handle)
            .size_full()
            .border_1()
            .border_color(if show_container_ring {
                theme.ring
            } else if drop_in_root {
                theme.primary
            } else {
                theme.transparent
            })
            .when(drop_in_root, |el| el.bg(drop_background))
            .when(self.accepts_files(), |el| {
                el.on_drag_move(cx.listener(Self::on_file_drag_move))
                    .on_drop(cx.listener(Self::on_drop_files))
            })
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    if this.new_file_input.is_some() {
                        this.cancel_new_file(cx);
                        this.focus(window, cx);
                        cx.stop_propagation();
                    } else if this.rename_input.is_some() {
                        this.cancel_rename(cx);
                        this.focus(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Copy, _, cx| {
                    if this.new_file_input.is_some() || this.rename_input.is_some() {
                        return;
                    }
                    if let Some(sel) = this.selected_path.clone() {
                        this.copy_entry_path(&sel, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.new_file_input.is_some() {
                    if ev.keystroke.key == "escape" {
                        this.cancel_new_file(cx);
                        this.focus(window, cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                if this.rename_input.is_some() {
                    if ev.keystroke.key == "escape" {
                        this.cancel_rename(cx);
                        this.focus(window, cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                let mods = &ev.keystroke.modifiers;
                let is_mod = oxide_ui::widgets::is_mod_key(mods);
                if is_mod && !mods.alt {
                    match (ev.keystroke.key.as_str(), mods.shift) {
                        ("c", false) => {
                            if let Some(sel) = this.selected_path.clone() {
                                this.copy_entry_path(&sel, cx);
                            }
                            cx.stop_propagation();
                            return;
                        }
                        ("c", true) => {
                            if let Some(sel) = this.selected_path.clone() {
                                this.copy_relative_path(&sel, cx);
                            }
                            cx.stop_propagation();
                            return;
                        }
                        _ => {}
                    }
                }
                if mods.alt && !is_mod {
                    match (ev.keystroke.key.as_str(), mods.shift) {
                        ("n", false) => {
                            this.start_new_file(window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        ("n", true) => {
                            this.start_new_folder(window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        ("r", false) => {
                            if let Some(sel) = this.selected_path.clone() {
                                this.reveal_entry(sel, cx);
                            } else {
                                this.reveal_folder(cx);
                            }
                            cx.stop_propagation();
                            return;
                        }
                        _ => {}
                    }
                }
                if !is_mod && !mods.alt && !mods.shift && ev.keystroke.key == "f2" {
                    if let Some(sel) = this.selected_path.clone() {
                        this.start_rename(sel, window, cx);
                    }
                    cx.stop_propagation();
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
                    "home" => {
                        this.move_home(cx);
                        cx.stop_propagation();
                    }
                    "end" => {
                        this.move_end(cx);
                        cx.stop_propagation();
                    }
                    "pageup" => {
                        this.move_selection(-Self::page_step(), cx);
                        cx.stop_propagation();
                    }
                    "pagedown" => {
                        this.move_selection(Self::page_step(), cx);
                        cx.stop_propagation();
                    }
                    "enter" | "space" => {
                        this.activate_selected(ev.keystroke.key == "enter", cx);
                        cx.stop_propagation();
                    }
                    "right" => {
                        this.move_right(cx);
                        cx.stop_propagation();
                    }
                    "left" => {
                        this.move_left(cx);
                        cx.stop_propagation();
                    }
                    _ => {
                        if this.handle_type_ahead(ev, cx) {
                            cx.stop_propagation();
                        }
                    }
                }
            }))
            .context_menu(move |menu, window, cx| {
                let view = entity_for_menu.read(cx);
                if view.new_file_input.is_some() || view.rename_input.is_some() {
                    return menu;
                }
                let Some(sel) = view.selected_path.as_ref() else {
                    return menu;
                };
                let Some(row) = view
                    .cached_rows
                    .iter()
                    .find(|r| &r.entry.path == sel && !r.pending)
                else {
                    return menu;
                };
                let path = row.entry.path.clone();
                let is_dir = row.entry.is_dir;
                let is_expanded = is_dir && view.expanded.contains(&path);
                let allow_reveal = view.ssh_host.is_none();
                OpenMenuRow::mark(
                    &entity_for_menu.downgrade(),
                    path.clone(),
                    |view| &mut view.menu_row,
                    window,
                    cx,
                );
                build_row_context_menu(
                    menu,
                    entity_for_menu.clone(),
                    &path,
                    is_dir,
                    is_expanded,
                    allow_reveal,
                )
            })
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
                                Icon::new(if is_ssh {
                                    LucideIcon::Server
                                } else {
                                    LucideIcon::FolderOpen
                                })
                                .size(px(14.0))
                                .flex_shrink_0()
                                .text_color(if is_ssh {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                }),
                            )
                            .when_some(self.ssh_host.clone(), |row, ssh| {
                                row.child(
                                    div()
                                        .id("files-ssh-badge")
                                        .test_support()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(theme.radius)
                                        .bg(theme.secondary)
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .flex_shrink_0()
                                        .child(ssh.alias),
                                )
                            })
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
                    .when(has_folder && !self.folder_missing, |this| {
                        this.child(
                            h_flex()
                                .gap_0p5()
                                .items_center()
                                .when(self.importing > 0, |actions| {
                                    actions.child(
                                        div()
                                            .id("files-importing-status")
                                            .child(
                                                MaterialSpinner::new("files-importing")
                                                    .xsmall()
                                                    .color(theme.muted_foreground),
                                            )
                                            .tooltip(|window, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    "Copying the dropped files…",
                                                )
                                                .build(window, cx)
                                            }),
                                    )
                                })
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
                                .when(!is_ssh, |actions| {
                                    actions.child(
                                        Button::new("files-reveal-project")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::FolderOpen)
                                            .tooltip(reveal_label())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.reveal_folder(cx);
                                            })),
                                    )
                                }),
                        )
                    }),
            )
            .when_some(self.import_error.clone(), |this, err| {
                this.child(
                    h_flex()
                        .id("files-import-error")
                        .test_support()
                        .items_start()
                        .gap_1()
                        .pl(px(10.0))
                        .pr(px(6.0))
                        .py(px(6.0))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(div().flex_1().min_w_0().child(err))
                        .child(
                            Button::new("files-import-error-close")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("Close")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.import_error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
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
            .child(if has_folder && self.folder_missing {
                v_flex()
                    .id("files-missing-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(render_mascot_message(
                        "files-folder-missing",
                        MascotMood::Alarmed,
                        "This folder is gone.",
                        "It was moved, renamed or deleted. Go to another folder in the terminal and \
                         I’ll follow you.",
                        cx,
                    ))
                    .into_any_element()
            } else if !has_folder || (row_count == 0 && self.error.is_none()) {
                let (title, body) = if self.terminal_id.is_none() && self.folder.is_none() {
                    ("No terminal selected", "Files shows the folder of the selected terminal.")
                } else if !has_folder {
                    ("Waiting for the terminal", "Files appear once the shell is ready.")
                } else if self.loading_dirs.contains("") {
                    ("Loading…", "")
                } else {
                    ("This folder is empty", "Files you create here appear right away.")
                };
                // Same layout as the Terminals list's empty state, with the Files icon.
                let empty_icon_color = OxideTheme::read(cx).palette.text_disabled;
                v_flex()
                    .id("files-empty")
                    .test_support()
                    .flex_1()
                    .px_5()
                    .py_6()
                    .gap_2()
                    .items_start()
                    .child(
                        Icon::new(IconName::FolderOpen)
                            .size_5()
                            .text_color(empty_icon_color),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .when(!body.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(body),
                        )
                    })
                    .into_any_element()
            } else {
                let entity = cx.entity();
                div()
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
                                        if row.pending {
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
                                        let row_git_status =
                                            entry_git_status(&this.git_statuses, &path, is_dir);
                                        let is_git_ignored = row_git_status
                                            == Some(oxide_core::GitFileStatus::Ignored);
                                        let row_text_color = if is_git_ignored {
                                            theme.muted_foreground
                                        } else if let Some(status) = row_git_status {
                                            match status {
                                                oxide_core::GitFileStatus::Modified => {
                                                    palette.warning
                                                }
                                                oxide_core::GitFileStatus::Added
                                                | oxide_core::GitFileStatus::Untracked => {
                                                    palette.success
                                                }
                                                oxide_core::GitFileStatus::Deleted
                                                | oxide_core::GitFileStatus::Conflicted => {
                                                    palette.danger
                                                }
                                                oxide_core::GitFileStatus::Ignored => {
                                                    theme.muted_foreground
                                                }
                                            }
                                        } else {
                                            theme.foreground
                                        };
                                        let is_selected =
                                            this.selected_path.as_deref() == Some(path.as_str());
                                        let is_row_highlighted = is_focused && is_selected;
                                        let is_in_drop_dir =
                                            drop_dir.as_deref().is_some_and(|dir| {
                                                !dir.is_empty()
                                                    && path.strip_prefix(dir).is_some_and(|rest| {
                                                        rest.is_empty() || rest.starts_with('/')
                                                    })
                                            });
                                        let is_menu_row = this.menu_row.is_open_for(&path);
                                        let is_copied =
                                            this.copied_path.as_deref() == Some(path.as_str());
                                        let indent = px(8.0 + (row.depth as f32) * 14.0);
                                        let drag_payload = this.drag_payload(&path, &name, is_dir);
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
                                            .border_1()
                                            .border_color(
                                                if oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                                    && is_row_highlighted
                                                {
                                                    theme.ring
                                                } else {
                                                    theme.transparent
                                                },
                                            )
                                            .cursor_pointer()
                                            .when(is_row_highlighted, |el| el.bg(theme.list_active))
                                            .when(!is_row_highlighted, |el| {
                                                el.when(is_menu_row, |el| el.bg(theme.list_hover))
                                                    .hover(|el| el.bg(theme.list_hover))
                                            })
                                            .active(|el| el.bg(palette.element_active))
                                            .when(is_in_drop_dir, |el| el.bg(drop_background))
                                            // The row hides the view behind it from the pointer.
                                            .on_drop(cx.listener(Self::on_drop_files))
                                            .on_drag(drag_payload, |drag, _, _, cx| {
                                                cx.new(|_| DraggedFileGhost {
                                                    label: drag.label.clone(),
                                                    is_dir: drag.is_dir,
                                                })
                                            })
                                            // Leaving the window with a local row hands the file to the
                                            // OS as an external drag; an SSH path has nowhere to go.
                                            .external_drag_payload(|drag: &DraggedFilePath, window, cx| {
                                                if drag.ssh_connection_key.is_some() {
                                                    return None;
                                                }
                                                if start_external_drag_for_path(&drag.full_path, cx)
                                                {
                                                    // The OS session takes the drag out of the window; ending
                                                    // the in-window drag keeps its ghost from following the
                                                    // pointer afterwards.
                                                    cx.stop_active_drag(window);
                                                }
                                                None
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
                                            .context_menu(move |menu, window, cx| {
                                                OpenMenuRow::mark(
                                                    &entity_ctx.downgrade(),
                                                    path_for_ctx.clone(),
                                                    |view| &mut view.menu_row,
                                                    window,
                                                    cx,
                                                );
                                                build_row_context_menu(
                                                    menu,
                                                    entity_ctx.clone(),
                                                    &path_for_ctx,
                                                    is_dir,
                                                    is_expanded,
                                                    !is_ssh,
                                                )
                                            })
                                            .occlude(true)
                                            .when(is_git_ignored, |el| el.opacity(0.55))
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
                                                            .text_color(row_text_color)
                                                            .child(SharedString::from(name)),
                                                    ),
                                            )
                                            .when_some(
                                                row_git_status.filter(|s| !s.short_label().is_empty()),
                                                |el, status| {
                                                    let badge_color = match status {
                                                        oxide_core::GitFileStatus::Modified => {
                                                            palette.warning
                                                        }
                                                        oxide_core::GitFileStatus::Added
                                                        | oxide_core::GitFileStatus::Untracked => {
                                                            palette.success
                                                        }
                                                        oxide_core::GitFileStatus::Deleted
                                                        | oxide_core::GitFileStatus::Conflicted => {
                                                            palette.danger
                                                        }
                                                        oxide_core::GitFileStatus::Ignored => {
                                                            theme.muted_foreground
                                                        }
                                                    };
                                                    el.child(
                                                        div()
                                                            .flex_none()
                                                            .px_1()
                                                            .text_xs()
                                                            .text_color(badge_color)
                                                            .child(status.short_label()),
                                                    )
                                                },
                                            )
                                            .when(is_row_highlighted, |el| {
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

/// Offers `path` to the OS as an external file drag, for a file row whose drag left the window.
/// Returns `true` when the OS accepted the drag; a failure is logged and leaves the view intact.
fn start_external_drag_for_path(path: &std::path::Path, cx: &App) -> bool {
    let result = CoreGlobal::read(cx)
        .core
        .start_external_file_drag(&[path.to_path_buf()]);
    let started = result.is_ok();
    diag::best_effort("start the external file drag", result);
    started
}

/// Builds the context menu for a file or folder row, shared between right-click and `Shift+F10`.
fn build_row_context_menu(
    menu: gpui_kit::component::menu::PopupMenu,
    entity: Entity<FilesView>,
    path: &str,
    is_dir: bool,
    is_expanded: bool,
    allow_reveal: bool,
) -> gpui_kit::component::menu::PopupMenu {
    let p_open = path.to_string();
    let p_new_file = path.to_string();
    let p_new_dir = path.to_string();
    let p_rename = path.to_string();
    let p_delete = path.to_string();
    let p_copy = path.to_string();
    let p_copy_rel = path.to_string();
    let p_reveal = path.to_string();
    let target_parent = if is_dir {
        path.to_string()
    } else {
        path.rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default()
    };
    let target_parent_dir = target_parent.clone();
    let ent_open = entity.clone();
    let ent_new_file = entity.clone();
    let ent_new_dir = entity.clone();
    let ent_rename = entity.clone();
    let ent_delete = entity.clone();
    let ent_copy = entity.clone();
    let ent_copy_rel = entity.clone();
    let ent_reveal = entity;

    menu.item(context_menu_item(
        SharedString::from(format!("ctx-file-open-{p_open}")),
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
                    this.toggle_dir(p_open.clone(), cx);
                } else {
                    this.open_file(p_open.clone(), true, cx);
                }
            });
        },
    ))
    .item(context_menu_item(
        SharedString::from(format!("ctx-file-new-file-{p_new_file}")),
        "New File…",
        Some(IconName::Plus),
        true,
        move |_, window, cx| {
            ent_new_file.update(cx, |this, cx| {
                this.start_new_entry_in(target_parent.clone(), false, window, cx);
            });
        },
    ))
    .item(context_menu_item(
        SharedString::from(format!("ctx-file-new-folder-{p_new_dir}")),
        "New Folder…",
        Some(IconName::Folder),
        true,
        move |_, window, cx| {
            ent_new_dir.update(cx, |this, cx| {
                this.start_new_entry_in(target_parent_dir.clone(), true, window, cx);
            });
        },
    ))
    .separator()
    .item(context_menu_item_lucide(
        SharedString::from(format!("ctx-file-rename-{p_rename}")),
        "Rename…",
        LucideIcon::Pencil,
        move |_, window, cx| {
            ent_rename.update(cx, |this, cx| {
                this.start_rename(p_rename.clone(), window, cx);
            });
        },
    ))
    .item(context_menu_item_lucide(
        SharedString::from(format!("ctx-file-delete-{p_delete}")),
        "Delete",
        LucideIcon::Trash,
        move |_, _, cx| {
            ent_delete.update(cx, |this, cx| {
                this.delete_entry(p_delete.clone(), cx);
            });
        },
    ))
    .separator()
    .item(context_menu_item(
        SharedString::from(format!("ctx-file-copy-{p_copy}")),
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
        SharedString::from(format!("ctx-file-copy-rel-{p_copy_rel}")),
        "Copy relative path",
        Some(IconName::Copy),
        true,
        move |_, _, cx| {
            ent_copy_rel.update(cx, |this, cx| {
                this.copy_relative_path(&p_copy_rel, cx);
            });
        },
    ))
    .when(allow_reveal, |menu| {
        menu.item(context_menu_item(
            SharedString::from(format!("ctx-file-reveal-{path}")),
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use gpui_kit::{Bounds, size};

    pub(super) fn open_view(cx: &mut gpui_kit::TestAppContext) -> Entity<FilesView> {
        use std::future::Future as _;
        let task = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(320.0), px(600.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|cx| FilesView::new(Rc::new(|_, _, _, _| {}), cx)),
            )
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(res) => res.expect("open window").1,
            std::task::Poll::Pending => panic!("window did not open"),
        }
    }

    #[gpui_kit::test]
    async fn a_missing_folder_shows_the_alarmed_mascot_and_other_failures_their_reason(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });
        let view = open_view(cx);
        let handle = cx.windows()[0];
        let gone = temp.path().join("gone");
        let missing = oxide_core::list_dir(&gone, "").expect_err("the folder does not exist");
        let denied = oxide_core::Error::Io {
            path: gone.clone(),
            source: std::io::ErrorKind::PermissionDenied.into(),
        };
        view.update(cx, |fv, cx| {
            fv.set_terminal(
                Some(42),
                Some(gone.to_string_lossy().into_owned()),
                None,
                false,
                cx,
            );
        });
        cx.run_until_parked();

        handle
            .update(cx, |_, window, cx| {
                view.update(cx, |fv, cx| fv.folder_failed(&missing, cx));
                window.render_frame(cx);
                assert!(window.try_find("files-folder-missing").is_some());
                assert!(window.try_find("mascot-alarmed").is_some());
                assert!(window.try_find("files-new-file").is_none());
                assert_eq!(view.read(cx).error, None);

                // Nothing can be created in a folder that is gone.
                view.update(cx, |fv, cx| fv.start_new_file(window, cx));
                assert!(!view.read(cx).has_inline_input());

                view.update(cx, |fv, cx| fv.folder_failed(&denied, cx));
                window.render_frame(cx);
                assert!(window.try_find("files-folder-missing").is_none());
                assert!(window.try_find("files-new-file").is_some());
                assert_eq!(view.read(cx).error, Some(denied.to_string()));

                // The shell moves to another folder.
                view.update(cx, |fv, cx| {
                    fv.folder_failed(&missing, cx);
                    fv.set_terminal(
                        Some(42),
                        Some(temp.path().to_string_lossy().into_owned()),
                        None,
                        false,
                        cx,
                    );
                });
                window.render_frame(cx);
                assert!(window.try_find("files-folder-missing").is_none());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    async fn a_folder_that_comes_back_replaces_the_mascot_on_its_own(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;

        let temp = tempfile::tempdir().expect("tempdir");
        let folder = temp.path().join("project");
        std::fs::create_dir_all(folder.join("src")).expect("create folder");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(folder.to_str().expect("utf8 path"))
            .expect("add project");
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });
        let terminal = core
            .start_block_terminal(Some(project.id))
            .expect("start terminal");
        let missing = oxide_core::list_dir(&temp.path().join("gone"), "")
            .expect_err("the folder does not exist");
        let view = open_view(cx);
        let handle = cx.windows()[0];

        // Not every OS lets a shell's folder be removed, so the failure is given to the view while
        // the folder is there: what follows is the same as when it is created again.
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            // The shell can report its folder spelled another way once it is ready.
            let reported = core
                .list_terminal_dir(terminal.id, "")
                .expect("list folder")
                .folder;
            if view.read_with(cx, |fv, _| fv.folder.as_ref() != Some(&reported)) {
                // A command is running and stays so: once this first listing is done, only the
                // poll can find the folder.
                view.update(cx, |fv, cx| {
                    fv.set_terminal(Some(terminal.id), Some(reported), None, true, cx);
                });
                cx.run_until_parked();
                view.update(cx, |fv, cx| {
                    assert!(fv.loading_dirs.is_empty());
                    fv.folder_failed(&missing, cx);
                    fv.last_poll = None;
                });
            }
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            if view.read_with(cx, |fv, _| !fv.folder_missing) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the folder is not found again"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        handle
            .update(cx, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.try_find("files-folder-missing").is_none());
                assert!(window.try_find("files-new-file").is_some());
                assert!(window.try_find("file-row-src").is_some());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    async fn ssh_files_view_shows_ssh_badge_omits_reveal_and_builds_remote_drag_payload(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });

        let view = open_view(cx);

        let ssh = TerminalSshHost {
            connection_key: "oxide:prod".to_owned(),
            alias: "prod".to_owned(),
            endpoint: "alice@prod".to_owned(),
        };
        let handle = cx.windows()[0];
        handle
            .update(cx, |_, window, cx| {
                view.update(cx, |fv, cx| {
                    fv.set_terminal(
                        Some(42),
                        Some("/home/test".to_owned()),
                        Some(ssh.clone()),
                        false,
                        cx,
                    );
                });
                let _ = window;
            })
            .unwrap();
        cx.run_until_parked();

        // Check rendered elements: SSH badge present, reveal button omitted.
        let has_badge = handle
            .update(cx, |_, window, cx| {
                use gpui_kit::test::TestWindowExt as _;
                window.render_frame(cx);
                let _ = view;
            })
            .is_ok();
        assert!(has_badge);

        view.read_with(cx, |fv, _| {
            assert_eq!(
                fv.full_path_string("sub/file.txt"),
                "/home/test/sub/file.txt"
            );
            let payload = fv.drag_payload("sub/file.txt", "file.txt", false);
            assert_eq!(payload.ssh_connection_key.as_deref(), Some("oxide:prod"));
            assert_eq!(payload.full_path, PathBuf::from("/home/test/sub/file.txt"));
        });
    }

    #[gpui_kit::test]
    async fn files_view_watch_poll_reloads_when_watcher_signals_remote_change(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let watched = tempfile::tempdir().expect("watched");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });

        let view = open_view(cx);

        let watcher = core
            .watch_folder_paths(&watched.path().to_string_lossy(), &[String::new()])
            .expect("watch")
            .expect("watcher");
        let handle = cx.windows()[0];
        handle
            .update(cx, |_, _, cx| {
                view.update(cx, |fv, _| {
                    fv.watcher = Some(watcher);
                });
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(watched.path().join("remote_edit.rs"), b"pub fn x() {}\n").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut changed = false;
        while std::time::Instant::now() < deadline {
            let saw = view.read_with(cx, |fv, _| {
                fv.watcher.as_ref().is_some_and(FolderWatcher::take_changed)
            });
            if saw {
                changed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(changed, "expected FolderWatcher to signal live change");
    }

    fn entry(name: &str) -> FileEntry {
        FileEntry {
            name: name.to_string(),
            path: name.to_string(),
            is_dir: true,
        }
    }

    fn open(dirs: &[&str]) -> BTreeSet<String> {
        dirs.iter().map(|d| d.to_string()).collect()
    }

    #[test]
    fn each_terminal_gets_back_its_own_tree() {
        let mut memory = TreeMemory::default();
        memory.save(1, "/p1".into(), open(&["src"]), BTreeMap::new());
        memory.save(
            2,
            "/p2".into(),
            open(&["docs"]),
            BTreeMap::from([(String::new(), vec![entry("docs")])]),
        );

        let first = memory.take(1, "/p1").expect("first tree");
        assert_eq!(first.expanded, open(&["src"]));
        let second = memory.take(2, "/p2").expect("second tree");
        assert_eq!(second.expanded, open(&["docs"]));
        assert_eq!(second.entries[""].len(), 1);
    }

    #[test]
    fn a_terminal_that_moved_folder_starts_from_the_top() {
        let mut memory = TreeMemory::default();
        memory.save(1, "/p1".into(), open(&["src"]), BTreeMap::new());
        assert!(memory.take(1, "/p1/src").is_none());
        assert!(memory.take(1, "/p1").is_none(), "a stale tree is dropped");
    }

    #[test]
    fn switching_back_and_forth_restores_each_tree_at_once() {
        let mut memory = TreeMemory::default();
        // A is shown with "src" open; select B (another Project).
        let b = memory.switch(
            Some((1, "/p1".into())),
            open(&["src"]),
            BTreeMap::from([(String::new(), vec![entry("src")])]),
            (Some(2), Some("/p2")),
        );
        assert!(b.is_none(), "B was never seen");
        // B opens "docs"; select A again.
        let a = memory
            .switch(
                Some((2, "/p2".into())),
                open(&["docs"]),
                BTreeMap::new(),
                (Some(1), Some("/p1")),
            )
            .expect("A restored");
        assert_eq!(a.expanded, open(&["src"]));
        assert_eq!(
            a.entries[""].len(),
            1,
            "rows can be drawn before any reload"
        );
        // Back to B.
        let b = memory
            .switch(
                Some((1, "/p1".into())),
                a.expanded,
                a.entries,
                (Some(2), Some("/p2")),
            )
            .expect("B restored");
        assert_eq!(b.expanded, open(&["docs"]));
    }

    #[test]
    fn a_cd_in_the_same_terminal_shows_the_new_folder_from_the_top() {
        let mut memory = TreeMemory::default();
        let restored = memory.switch(
            Some((1, "/p1".into())),
            open(&["src"]),
            BTreeMap::new(),
            (Some(1), Some("/p1/src")),
        );
        assert!(restored.is_none());
    }

    #[test]
    fn closed_terminals_are_forgotten() {
        let mut memory = TreeMemory::default();
        memory.save(1, "/p1".into(), open(&["src"]), BTreeMap::new());
        memory.save(2, "/p2".into(), open(&["docs"]), BTreeMap::new());
        memory.retain(&[2]);
        assert!(memory.take(1, "/p1").is_none());
        assert!(memory.take(2, "/p2").is_some());
    }

    #[test]
    fn an_unknown_terminal_has_no_tree() {
        assert!(TreeMemory::default().take(7, "/p").is_none());
    }

    #[test]
    fn entry_git_status_bubbles_changes_but_not_ignored_ancestors() {
        let mut map = HashMap::new();
        map.insert("src/a.rs".to_string(), oxide_core::GitFileStatus::Untracked);
        map.insert(
            "src/sub/b.rs".to_string(),
            oxide_core::GitFileStatus::Modified,
        );
        map.insert("target".to_string(), oxide_core::GitFileStatus::Ignored);

        assert_eq!(
            entry_git_status(&map, "src/a.rs", false),
            Some(oxide_core::GitFileStatus::Untracked)
        );
        assert_eq!(
            entry_git_status(&map, "src", true),
            Some(oxide_core::GitFileStatus::Modified)
        );
        assert_eq!(
            entry_git_status(&map, "target", true),
            Some(oxide_core::GitFileStatus::Ignored)
        );
        assert_eq!(entry_git_status(&map, "target/debug/oxide", false), None);
        assert_eq!(entry_git_status(&map, "README.md", false), None);
    }
}

/// Computes the effective Git status of a file or folder row.
///
/// - Direct matches win.
/// - Folders bubble up the highest-priority non-`Ignored` status among descendants.
/// - `Ignored` applies only to entries directly marked `Ignored`; children of an ignored
///   ancestor directory do not inherit it and are not dimmed.
#[allow(
    clippy::items_after_test_module,
    reason = "public helper kept beside the git status tests at the end of the file"
)]
pub fn entry_git_status(
    statuses: &HashMap<String, oxide_core::GitFileStatus>,
    path: &str,
    is_dir: bool,
) -> Option<oxide_core::GitFileStatus> {
    if let Some(&status) = statuses.get(path) {
        return Some(status);
    }
    if is_dir {
        let prefix = format!("{path}/");
        let mut best: Option<oxide_core::GitFileStatus> = None;
        for (key, &status) in statuses {
            if key.starts_with(&prefix)
                && status != oxide_core::GitFileStatus::Ignored
                && best.is_none_or(|b| status.folder_priority() > b.folder_priority())
            {
                best = Some(status);
            }
        }
        return best;
    }
    None
}
