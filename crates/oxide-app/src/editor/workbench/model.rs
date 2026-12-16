//! The Code workspace's state and rules: open tabs, their buffers' dirty state, navigation history,
//! rename and signature-help state and preview state. It opens no window: the view owns it and
//! keeps focus, scroll, drag, popovers, input handling and drawing.

use std::collections::VecDeque;

use lsp_types::Diagnostic;
use oxide_code::indentation::LineEnding;
use oxide_code::languages::editor_language;
use oxide_code::navigation::DocumentSymbolItem;
use oxide_core::FileContent;

use crate::editor::preview::{FileViewMode, PreviewCapability, preview_capability};
use crate::editor::preview_state::PreviewState;

const NAV_HISTORY_CAP: usize = 64;

/// A place in a file, zero-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NavLocation {
    pub(super) path: String,
    pub(super) line: u32,
    pub(super) col: u32,
}

/// One open file. `B` is what the view keeps for the tab's buffer: the editor, its decorations,
/// subscriptions and background tasks.
pub(super) struct EditorTab<B = ()> {
    pub(super) path: String,
    pub(super) unpinned: bool,
    pub(super) loading: bool,
    pub(super) saved_content: String,
    pub(super) dirty: bool,
    pub(super) externally_modified: bool,
    pub(super) binary: bool,
    pub(super) truncated: bool,
    pub(super) size: u64,
    pub(super) line_ending: LineEnding,
    pub(super) language_override: Option<String>,
    pub(super) preview_capability: PreviewCapability,
    pub(super) view_mode: FileViewMode,
    pub(super) split_requested: bool,
    pub(super) preview_state: PreviewState,
    pub(super) syntax_diagnostics: Vec<Diagnostic>,
    /// The buffer's text as of the last edit, to tell what the next one inserted.
    pub(super) last_text: String,
    pub(super) symbols: Vec<DocumentSymbolItem>,
    pub(super) symbols_dirty: bool,
    pub(super) buffer: B,
}

/// What an edit changed about a tab.
pub(super) struct TextChange {
    pub(super) previous: String,
    pub(super) dirty: bool,
    pub(super) dirty_changed: bool,
    pub(super) was_unpinned: bool,
}

impl<B> EditorTab<B> {
    /// A tab still loading its file. Without `pin` it is the preview tab the next one replaces.
    pub(super) fn new(path: &str, pin: bool, buffer: B) -> Self {
        let preview_capability = preview_capability(path, None);
        let view_mode = if preview_capability.is_dual_mode() || preview_capability.is_preview_only()
        {
            FileViewMode::Preview
        } else {
            FileViewMode::Code
        };
        Self {
            path: path.to_string(),
            unpinned: !pin,
            loading: true,
            saved_content: String::new(),
            dirty: false,
            externally_modified: false,
            binary: false,
            truncated: false,
            size: 0,
            line_ending: LineEnding::Lf,
            language_override: None,
            preview_capability,
            view_mode,
            split_requested: false,
            preview_state: PreviewState::default(),
            syntax_diagnostics: Vec::new(),
            last_text: String::new(),
            symbols: Vec::new(),
            symbols_dirty: true,
            buffer,
        }
    }

    pub(super) fn has_text_buffer(&self) -> bool {
        !self.binary && !self.preview_capability.is_preview_only()
    }

    pub(super) fn effective_language(&self) -> String {
        self.language_override
            .clone()
            .unwrap_or_else(|| editor_language(&self.path).to_string())
    }

    pub(super) fn refresh_delimited_table(&mut self) {
        self.preview_state
            .refresh_delimited_table(self.preview_capability.delimited_kind());
    }

    pub(super) fn set_preview_content(&mut self, content: String) {
        self.preview_state.content = content;
        self.refresh_delimited_table();
    }

    /// Takes the file as read from disk: the tab is clean and in step with it.
    pub(super) fn load(&mut self, file: &FileContent) {
        self.loading = false;
        self.binary = file.binary;
        self.truncated = file.truncated;
        self.size = file.size;
        self.line_ending = LineEnding::detect(&file.content);
        self.saved_content.clone_from(&file.content);
        self.last_text.clone_from(&file.content);
        self.dirty = false;
        self.externally_modified = false;
    }

    /// Records that `written` reached the disk while the buffer now holds `current`.
    pub(super) fn mark_saved(&mut self, written: &str, current: &str) {
        self.saved_content = written.to_string();
        self.dirty = current != written;
        self.externally_modified = false;
    }

    /// Chooses the language by hand, which also decides what can be previewed.
    pub(super) fn set_language(&mut self, language: &str) {
        self.language_override = Some(language.to_string());
        self.preview_capability = preview_capability(&self.path, Some(language));
        self.refresh_delimited_table();
        if !self.preview_capability.is_dual_mode() {
            self.view_mode = FileViewMode::Code;
            self.split_requested = false;
        }
    }

    /// Switches between Code, Preview and Split; `text` is the buffer the preview renders.
    pub(super) fn set_view_mode(&mut self, mode: FileViewMode, text: impl FnOnce() -> String) {
        self.split_requested = mode == FileViewMode::Split;
        if matches!(mode, FileViewMode::Preview | FileViewMode::Split) {
            self.set_preview_content(text());
        }
        self.view_mode = mode;
    }

    /// Shows the editor of a tab that was only previewing.
    pub(super) fn leave_preview(&mut self) {
        if self.view_mode == FileViewMode::Preview {
            self.view_mode = FileViewMode::Code;
            self.split_requested = false;
        }
    }

    /// Starts a new update of the split preview, superseding the ones still waiting.
    pub(super) fn next_preview_generation(&mut self) -> u64 {
        self.preview_state.update_generation = self.preview_state.update_generation.wrapping_add(1);
        self.preview_state.update_generation
    }

    /// Shows `content` in the split preview unless a newer edit or a mode change superseded it.
    pub(super) fn apply_debounced_preview(&mut self, generation: u64, content: String) -> bool {
        let current = self.preview_state.update_generation == generation
            && self.view_mode == FileViewMode::Split;
        if current {
            self.set_preview_content(content);
        }
        current
    }
}

/// The Code workspace of one Project or folder.
pub(super) struct WorkbenchModel<B = ()> {
    tabs: Vec<EditorTab<B>>,
    active_path: Option<String>,
    maximized_code: bool,
    /// Where to put the cursor once the file it is in has loaded.
    pending_jump: Option<NavLocation>,
    nav_back: VecDeque<NavLocation>,
    nav_forward: Vec<NavLocation>,
}

impl<B> Default for WorkbenchModel<B> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active_path: None,
            maximized_code: false,
            pending_jump: None,
            nav_back: VecDeque::new(),
            nav_forward: Vec::new(),
        }
    }
}

impl<B> WorkbenchModel<B> {
    pub(super) fn tabs(&self) -> &[EditorTab<B>] {
        &self.tabs
    }

    pub(super) fn tabs_mut(&mut self) -> &mut [EditorTab<B>] {
        &mut self.tabs
    }

    pub(super) fn tab(&self, path: &str) -> Option<&EditorTab<B>> {
        self.tabs.iter().find(|tab| tab.path == path)
    }

    pub(super) fn tab_mut(&mut self, path: &str) -> Option<&mut EditorTab<B>> {
        self.tabs.iter_mut().find(|tab| tab.path == path)
    }

    pub(super) fn active_path(&self) -> Option<&str> {
        self.active_path.as_deref()
    }

    pub(super) fn active_tab(&self) -> Option<&EditorTab<B>> {
        self.tab(self.active_path()?)
    }

    pub(super) fn active_tab_mut(&mut self) -> Option<&mut EditorTab<B>> {
        let active = self.active_path.as_deref()?;
        self.tabs.iter_mut().find(|tab| tab.path == active)
    }

    pub(super) fn activate(&mut self, path: &str) {
        self.active_path = Some(path.to_string());
    }

    /// Activates the tab already open on `path`, pinning it when asked. False when there is none.
    pub(super) fn activate_existing(&mut self, path: &str, pin: bool) -> bool {
        let Some(tab) = self.tab_mut(path) else {
            return false;
        };
        if pin {
            tab.unpinned = false;
        }
        self.activate(path);
        true
    }

    /// Adds and activates a tab. An unpinned one takes the place of the clean preview tab, which is
    /// returned so the view can close what it held.
    pub(super) fn insert(&mut self, tab: EditorTab<B>, pin: bool) -> Option<EditorTab<B>> {
        self.activate(&tab.path);
        if !pin && let Some(index) = self.tabs.iter().position(|t| t.unpinned && !t.dirty) {
            return Some(std::mem::replace(&mut self.tabs[index], tab));
        }
        self.tabs.push(tab);
        None
    }

    /// Closes the tab on `path`. When it was active, the tab now in its place (or the last) is.
    pub(super) fn remove(&mut self, path: &str) -> Option<EditorTab<B>> {
        let index = self.tabs.iter().position(|tab| tab.path == path)?;
        let removed = self.tabs.remove(index);
        if self.active_path() == Some(path) {
            self.active_path = self
                .tabs
                .get(index)
                .or_else(|| self.tabs.last())
                .map(|tab| tab.path.clone());
        }
        Some(removed)
    }

    /// Where Next (`forward`) or Previous tab goes, wrapping around. None with fewer than two tabs.
    pub(super) fn adjacent_index(&self, forward: bool) -> Option<usize> {
        let len = self.tabs.len();
        if len < 2 {
            return None;
        }
        let current = self
            .active_path()
            .and_then(|path| self.tabs.iter().position(|tab| tab.path == path))
            .unwrap_or(0);
        let step = if forward { 1 } else { len - 1 };
        Some((current + step) % len)
    }

    /// Records an edit of `path` that leaves it holding `current`. A dirty tab gets pinned. None
    /// while the file is still loading.
    pub(super) fn apply_text(&mut self, path: &str, current: &str) -> Option<TextChange> {
        let tab = self.tab_mut(path).filter(|tab| !tab.loading)?;
        let previous = std::mem::replace(&mut tab.last_text, current.to_string());
        let dirty = current != tab.saved_content;
        let was_unpinned = tab.unpinned;
        if dirty {
            tab.unpinned = false;
        }
        let dirty_changed = tab.dirty != dirty;
        tab.dirty = dirty;
        tab.symbols_dirty = true;
        Some(TextChange {
            previous,
            dirty,
            dirty_changed,
            was_unpinned,
        })
    }

    pub(super) fn dirty_count(&self) -> usize {
        self.tabs.iter().filter(|tab| tab.dirty).count()
    }

    pub(super) fn paths_to_save(&self) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|tab| tab.dirty && !tab.binary && !tab.truncated)
            .map(|tab| tab.path.clone())
            .collect()
    }

    /// The tabs without unsaved changes, other than `keep`: what Close others and Close all close.
    pub(super) fn clean_paths_except(&self, keep: Option<&str>) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|tab| Some(tab.path.as_str()) != keep && !tab.dirty)
            .map(|tab| tab.path.clone())
            .collect()
    }

    /// The loaded text files to compare with the disk, each with the content it was saved as.
    pub(super) fn tabs_to_check(&self) -> Vec<(String, String)> {
        self.tabs
            .iter()
            .filter(|tab| !tab.loading && !tab.binary)
            .map(|tab| (tab.path.clone(), tab.saved_content.clone()))
            .collect()
    }

    /// Takes the answer of a disk check made against `checked`. True when the tab changed.
    pub(super) fn set_externally_modified(
        &mut self,
        path: &str,
        checked: &str,
        modified: bool,
    ) -> bool {
        match self.tab_mut(path) {
            Some(tab)
                if !tab.loading
                    && tab.saved_content == checked
                    && tab.externally_modified != modified =>
            {
                tab.externally_modified = modified;
                true
            }
            _ => false,
        }
    }

    /// The folders holding open files, relative to the root.
    pub(super) fn watched_folders(&self) -> Vec<String> {
        let mut folders: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| {
                tab.path
                    .rsplit_once('/')
                    .map(|(folder, _)| folder.to_string())
                    .unwrap_or_default()
            })
            .collect();
        folders.sort_unstable();
        folders.dedup();
        folders
    }

    /// Remembers `origin` when the cursor is about to leave it for `target`, which starts a new
    /// branch of history: there is nothing to go forward to.
    pub(super) fn record_jump(&mut self, origin: Option<NavLocation>, target: &NavLocation) {
        if let Some(origin) = origin
            && origin != *target
        {
            self.push_nav_back(origin);
            self.nav_forward.clear();
        }
    }

    /// The place to go back to, keeping `current` to come forward to.
    pub(super) fn go_back(&mut self, current: Option<NavLocation>) -> Option<NavLocation> {
        let target = self.nav_back.pop_back()?;
        if let Some(current) = current
            && self.nav_forward.last() != Some(&current)
        {
            if self.nav_forward.len() >= NAV_HISTORY_CAP {
                self.nav_forward.remove(0);
            }
            self.nav_forward.push(current);
        }
        Some(target)
    }

    /// The place to go forward to, keeping `current` to come back to.
    pub(super) fn go_forward(&mut self, current: Option<NavLocation>) -> Option<NavLocation> {
        let target = self.nav_forward.pop()?;
        if let Some(current) = current {
            self.push_nav_back(current);
        }
        Some(target)
    }

    fn push_nav_back(&mut self, location: NavLocation) {
        if self.nav_back.back() == Some(&location) {
            return;
        }
        if self.nav_back.len() >= NAV_HISTORY_CAP {
            self.nav_back.pop_front();
        }
        self.nav_back.push_back(location);
    }

    /// Keeps a jump into a file that is still loading.
    pub(super) fn queue_jump(&mut self, jump: NavLocation) {
        self.pending_jump = Some(jump);
    }

    /// The jump waiting for `path`, now that it has loaded.
    pub(super) fn take_pending_jump(&mut self, path: &str) -> Option<NavLocation> {
        self.pending_jump.take_if(|jump| jump.path == path)
    }

    pub(super) fn maximized_code(&self) -> bool {
        self.maximized_code
    }

    /// Split needs the maximized workspace: restoring it turns Split tabs into Preview, and
    /// maximizing again brings their Split back. True when this changed anything.
    pub(super) fn set_maximized_code(&mut self, maximized: bool) -> bool {
        if self.maximized_code == maximized {
            return false;
        }
        self.maximized_code = maximized;
        for tab in &mut self.tabs {
            if !maximized && tab.view_mode == FileViewMode::Split {
                tab.view_mode = FileViewMode::Preview;
            } else if maximized && tab.split_requested {
                tab.view_mode = FileViewMode::Split;
            }
        }
        true
    }

    /// Whether the active tab can switch to `mode`.
    pub(super) fn accepts_view_mode(&self, mode: FileViewMode) -> bool {
        self.active_tab().is_some_and(|tab| {
            tab.preview_capability.is_dual_mode()
                && (mode != FileViewMode::Split || self.maximized_code)
        })
    }
}

#[cfg(test)]
mod tests;
