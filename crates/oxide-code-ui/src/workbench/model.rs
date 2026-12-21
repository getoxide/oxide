//! The Code workspace's state and rules: open tabs, their buffers' dirty state, navigation history,
//! rename and signature-help state and preview state. It opens no window: the view owns it and
//! keeps focus, scroll, drag, popovers, input handling and drawing.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use gpui_kit::component::input::Rope;
use lsp_types::{Diagnostic, Position, SignatureHelp};
use oxide_code::indentation::{LineEnding, detect_indentation};
use oxide_code::languages::editor_language;
use oxide_code::navigation::DocumentSymbolItem;
use oxide_core::FileContent;
use serde::{Deserialize, Serialize};

use crate::preview::{FileViewMode, PreviewCapability, preview_capability};
use crate::preview_state::PreviewState;

const NAV_HISTORY_CAP: usize = 64;
const CLOSED_TABS_CAP: usize = 32;
/// Minimum readable width (px) for each side-by-side editor group inside the Code half.
pub(super) const MIN_EDITOR_GROUP_WIDTH: f32 = 240.0;

fn default_editor_split_ratio() -> f32 {
    0.5
}

/// Cursor and scroll position persisted per open tab and kept on the Reopen Closed Tab stack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedTabState {
    #[serde(default)]
    pub line: u32,
    #[serde(default)]
    pub col: u32,
    #[serde(default)]
    pub scroll_x: f32,
    #[serde(default)]
    pub scroll_y: f32,
}

/// One persisted editor group inside a Code workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedEditorGroup {
    #[serde(default)]
    pub tabs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_path: Option<String>,
}

/// Persisted Code workspace session stored under `oxide:code-tabs:<context>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedCodeSession {
    #[serde(default)]
    pub tabs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_path: Option<String>,
    #[serde(default)]
    pub groups: Vec<PersistedEditorGroup>,
    #[serde(default)]
    pub active_group: usize,
    #[serde(default = "default_editor_split_ratio")]
    pub editor_split_ratio: f32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tab_states: BTreeMap<String, PersistedTabState>,
}

impl Default for PersistedCodeSession {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active_path: None,
            groups: Vec::new(),
            active_group: 0,
            editor_split_ratio: 0.5,
            tab_states: BTreeMap::new(),
        }
    }
}

impl PersistedCodeSession {
    /// Reads either the structured [`PersistedCodeSession`] or a legacy `Vec<String>` list.
    pub fn from_storage_value(value: serde_json::Value) -> Option<Self> {
        if value.is_array() {
            let tabs: Vec<String> = serde_json::from_value(value).ok()?;
            let active_path = tabs.first().cloned();
            let groups = if tabs.is_empty() {
                Vec::new()
            } else {
                vec![PersistedEditorGroup {
                    tabs: tabs.clone(),
                    active_path: active_path.clone(),
                }]
            };
            return Some(Self {
                tabs,
                active_path,
                groups,
                active_group: 0,
                editor_split_ratio: 0.5,
                tab_states: BTreeMap::new(),
            });
        }
        serde_json::from_value::<Self>(value).ok()
    }

    /// Returns all unique file paths referenced by this session in group order.
    pub fn all_paths(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        if !self.groups.is_empty() {
            for group in &self.groups {
                for path in &group.tabs {
                    if !path.is_empty() && seen.insert(path.clone()) {
                        out.push(path.clone());
                    }
                }
            }
        }
        for path in &self.tabs {
            if !path.is_empty() && seen.insert(path.clone()) {
                out.push(path.clone());
            }
        }
        out
    }
}

/// Entry on the bounded LIFO stack for Reopen Closed Tab (`Mod+Shift+T`).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ClosedTabEntry {
    pub(super) path: String,
    pub(super) group: usize,
    pub(super) index: usize,
    pub(super) unpinned: bool,
    pub(super) state: Option<PersistedTabState>,
}

/// For every path whose basename collides with another path in `paths`, returns the shortest
/// distinguishing parent path suffix (for example, `auth/mod.rs` and `users/mod.rs` map to
/// `"auth"` and `"users"`). Unique basenames are omitted so tabs display their plain filename.
pub(super) fn disambiguate_tab_parents(paths: &[String]) -> BTreeMap<String, String> {
    let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut unique_paths: BTreeSet<&str> = BTreeSet::new();
    for path in paths {
        if unique_paths.insert(path.as_str()) {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path.as_str());
            by_name.entry(name).or_default().push(path.as_str());
        }
    }

    let mut result = BTreeMap::new();
    for group in by_name.into_values() {
        if group.len() < 2 {
            continue;
        }
        let parent_parts: Vec<Vec<&str>> = group
            .iter()
            .map(|path| {
                let mut parts: Vec<&str> =
                    path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
                // Drop the filename itself.
                if !parts.is_empty() {
                    parts.pop();
                }
                parts
            })
            .collect();

        let max_depth = parent_parts.iter().map(Vec::len).max().unwrap_or(0);
        if max_depth == 0 {
            continue;
        }

        let mut depths = vec![1usize; group.len()];
        loop {
            let suffixes: Vec<String> = parent_parts
                .iter()
                .zip(depths.iter())
                .map(|(parts, &depth)| {
                    if parts.is_empty() {
                        String::new()
                    } else {
                        let start = parts.len().saturating_sub(depth);
                        parts[start..].join("/")
                    }
                })
                .collect();

            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for suffix in &suffixes {
                *counts.entry(suffix.as_str()).or_insert(0) += 1;
            }

            let mut grew = false;
            for (idx, suffix) in suffixes.iter().enumerate() {
                if counts.get(suffix.as_str()).copied().unwrap_or(0) > 1
                    && depths[idx] < parent_parts[idx].len()
                {
                    depths[idx] += 1;
                    grew = true;
                }
            }
            if !grew {
                for (path, suffix) in group.iter().zip(suffixes.into_iter()) {
                    if !suffix.is_empty() {
                        result.insert((*path).to_string(), suffix);
                    }
                }
                break;
            }
        }
    }
    result
}

/// One editor group inside the Code half, holding its own ordered tab paths and active tab.
/// The underlying [`EditorTab`] buffers live in [`WorkbenchModel`] so a file open in both
/// groups shares one buffer and LSP document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct EditorGroup {
    pub(super) tabs: Vec<String>,
    pub(super) active_path: Option<String>,
}

/// A place in a file, zero-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NavLocation {
    pub(super) path: String,
    pub(super) line: u32,
    pub(super) col: u32,
}

/// The signature popup of the call the cursor is in.
#[derive(Clone, Debug)]
pub struct SignatureHelpState {
    pub path: String,
    pub cursor_offset: usize,
    pub help: SignatureHelp,
    pub active_signature: usize,
}

/// Whether `offset` sits after a parenthesis that is not closed yet, looking back a few kilobytes.
pub(super) fn is_inside_call(text: &Rope, offset: usize) -> bool {
    let end = offset.min(text.len());
    let start = end.saturating_sub(4096);
    let slice = text.slice(start..end).to_string();
    let mut depth = 0i32;
    for ch in slice.chars().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    false
}

/// A rename being typed. `I` is the view's input field.
pub(super) struct RenameState<I> {
    pub(super) rel_path: String,
    pub(super) position: Position,
    pub(super) input: I,
}

/// What a background disk check discovered for a text tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DiskCheckOutcome {
    Unchanged,
    Modified,
    Deleted,
}

/// What the view should do after [`WorkbenchModel::apply_disk_check`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiskReloadAction {
    None,
    NotifyOnly,
    SilentReload,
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
    pub(super) deleted_on_disk: bool,
    pub(super) binary: bool,
    pub(super) truncated: bool,
    pub(super) size: u64,
    pub(super) content_fingerprint: Option<(u64, u64)>,
    pub(super) line_ending: LineEnding,
    pub(super) insert_spaces: bool,
    pub(super) tab_size: u16,
    pub(super) indentation_detected: bool,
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
    pub(super) git_head_content: Option<String>,
    pub(super) git_hunks: Vec<oxide_code::git_diff::DiffHunk>,
    pub(super) git_status: Option<oxide_core::GitFileStatus>,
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
            deleted_on_disk: false,
            binary: false,
            truncated: false,
            size: 0,
            content_fingerprint: None,
            line_ending: LineEnding::Lf,
            insert_spaces: true,
            tab_size: 4,
            indentation_detected: false,
            language_override: None,
            preview_capability,
            view_mode,
            split_requested: false,
            preview_state: PreviewState::default(),
            syntax_diagnostics: Vec::new(),
            last_text: String::new(),
            symbols: Vec::new(),
            symbols_dirty: true,
            git_head_content: None,
            git_hunks: Vec::new(),
            git_status: None,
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
        self.deleted_on_disk = false;
    }

    /// Infers indentation from `saved_content` and applies it to this tab only.
    pub(super) fn detect_and_apply_indentation(
        &mut self,
        default_insert_spaces: bool,
        default_tab_size: u16,
    ) {
        if let Some(detected) = detect_indentation(&self.saved_content, default_tab_size) {
            self.insert_spaces = detected.insert_spaces;
            self.tab_size = detected.tab_size;
            self.indentation_detected = true;
        } else {
            self.insert_spaces = default_insert_spaces;
            self.tab_size = default_tab_size;
            self.indentation_detected = false;
        }
    }

    /// Records that `written` reached the disk while the buffer now holds `current`.
    pub(super) fn mark_saved(&mut self, written: &str, current: &str) {
        self.saved_content = written.to_string();
        self.dirty = current != written;
        self.externally_modified = false;
        self.deleted_on_disk = false;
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
pub(super) struct WorkbenchModel<B = (), I = ()> {
    /// Shared buffer store keyed by `tab.path`.
    tabs: Vec<EditorTab<B>>,
    /// 1 or 2 side-by-side editor groups inside the Code half.
    groups: Vec<EditorGroup>,
    /// Index of the focused editor group (`< groups.len()`).
    active_group: usize,
    /// Horizontal split ratio between group 0 (left) and group 1 (right), clamped to `[0.1, 0.9]`.
    editor_split_ratio: f32,
    /// True when the Code half is too narrow for two minimum-width columns, visually showing
    /// only `active_group` without discarding the other group's tabs.
    editor_split_collapsed: bool,
    maximized_code: bool,
    /// Where to put the cursor once the file it is in has loaded.
    pending_jump: Option<NavLocation>,
    /// Cursor/scroll positions waiting to be applied once restored or reopened files load.
    pending_restore_states: BTreeMap<String, PersistedTabState>,
    /// Paths opened by Session restore so missing files on disk are skipped without error.
    restoring_paths: BTreeSet<String>,
    /// Bounded LIFO stack of recently closed tabs for Reopen Closed Tab (`Mod+Shift+T`).
    closed_tabs: VecDeque<ClosedTabEntry>,
    nav_back: VecDeque<NavLocation>,
    nav_forward: Vec<NavLocation>,
    rename: Option<RenameState<I>>,
    signature_help: Option<SignatureHelpState>,
    /// Numbers the signature requests, so a late answer is dropped.
    signature_help_seq: u64,
    /// Clipboard text produced by the most recent empty-selection line Copy/Cut,
    /// used to trigger VS Code-style line-wise Paste above the current line.
    last_line_copy: Option<String>,
}

impl<B, I> Default for WorkbenchModel<B, I> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            groups: vec![EditorGroup::default()],
            active_group: 0,
            editor_split_ratio: 0.5,
            editor_split_collapsed: false,
            maximized_code: false,
            pending_jump: None,
            pending_restore_states: BTreeMap::new(),
            restoring_paths: BTreeSet::new(),
            closed_tabs: VecDeque::new(),
            nav_back: VecDeque::new(),
            nav_forward: Vec::new(),
            rename: None,
            signature_help: None,
            signature_help_seq: 0,
            last_line_copy: None,
        }
    }
}

impl<B, I> WorkbenchModel<B, I> {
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

    pub(super) fn group_count(&self) -> usize {
        self.groups.len()
    }

    pub(super) fn has_split_groups(&self) -> bool {
        self.groups.len() == 2
    }

    pub(super) fn is_split_visually_active(&self) -> bool {
        self.groups.len() == 2 && !self.editor_split_collapsed
    }

    pub(super) fn active_group_index(&self) -> usize {
        self.active_group
    }

    pub(super) fn group_tabs(&self, group: usize) -> &[String] {
        self.groups
            .get(group)
            .map(|g| g.tabs.as_slice())
            .unwrap_or(&[])
    }

    pub(super) fn group_active_path(&self, group: usize) -> Option<&str> {
        self.groups
            .get(group)
            .and_then(|g| g.active_path.as_deref())
    }

    pub(super) fn group_active_tab(&self, group: usize) -> Option<&EditorTab<B>> {
        let path = self.group_active_path(group)?;
        self.tab(path)
    }

    pub(super) fn set_active_group(&mut self, group: usize) -> bool {
        if group >= self.groups.len() || self.active_group == group {
            return false;
        }
        self.active_group = group;
        true
    }

    pub(super) fn focus_next_group(&mut self) -> bool {
        if self.groups.len() < 2 {
            return false;
        }
        self.active_group = (self.active_group + 1) % self.groups.len();
        true
    }

    pub(super) fn focus_previous_group(&mut self) -> bool {
        if self.groups.len() < 2 {
            return false;
        }
        self.active_group = (self.active_group + self.groups.len() - 1) % self.groups.len();
        true
    }

    pub(super) fn activate_in_group(&mut self, group: usize, path: &str) -> bool {
        let Some(g) = self.groups.get_mut(group) else {
            return false;
        };
        if !g.tabs.iter().any(|p| p == path) {
            return false;
        }
        g.active_path = Some(path.to_string());
        self.active_group = group;
        true
    }

    pub(super) fn is_path_open_in_other_group(&self, group: usize, path: &str) -> bool {
        self.groups
            .iter()
            .enumerate()
            .any(|(idx, g)| idx != group && g.tabs.iter().any(|p| p == path))
    }

    pub(super) fn editor_split_ratio(&self) -> f32 {
        self.editor_split_ratio
    }

    pub(super) fn set_editor_split_ratio(&mut self, ratio: f32) {
        self.editor_split_ratio = ratio.clamp(0.1, 0.9);
    }

    pub(super) fn reset_editor_split_ratio(&mut self) {
        self.editor_split_ratio = 0.5;
    }

    pub(super) fn is_editor_split_collapsed(&self) -> bool {
        self.editor_split_collapsed
    }

    /// Updates narrow-width collapse state based on the Code half's pixel width.
    /// When narrower than two minimum-width columns, only the active group is shown
    /// visually while the hidden group's tabs remain open.
    pub(super) fn update_editor_area_width(&mut self, width: f32) -> bool {
        let collapsed =
            self.groups.len() == 2 && width > 1.0 && width < MIN_EDITOR_GROUP_WIDTH * 2.0;
        if self.editor_split_collapsed == collapsed {
            return false;
        }
        self.editor_split_collapsed = collapsed;
        true
    }

    pub(super) fn active_path(&self) -> Option<&str> {
        self.groups[self.active_group].active_path.as_deref()
    }

    pub(super) fn active_tab(&self) -> Option<&EditorTab<B>> {
        self.tab(self.active_path()?)
    }

    pub(super) fn active_tab_mut(&mut self) -> Option<&mut EditorTab<B>> {
        let active = self.active_path()?.to_string();
        self.tabs.iter_mut().find(|tab| tab.path == active)
    }

    #[cfg(test)]
    pub(super) fn activate(&mut self, path: &str) {
        if self.groups[self.active_group]
            .tabs
            .iter()
            .any(|p| p == path)
        {
            self.groups[self.active_group].active_path = Some(path.to_string());
            return;
        }
        if let Some(idx) = self
            .groups
            .iter()
            .position(|g| g.tabs.iter().any(|p| p == path))
        {
            self.active_group = idx;
            self.groups[idx].active_path = Some(path.to_string());
            return;
        }
        self.groups[self.active_group].active_path = Some(path.to_string());
    }

    pub(super) fn record_line_copy(&mut self, text: String) {
        self.last_line_copy = Some(text);
    }

    pub(super) fn clear_line_copy(&mut self) {
        self.last_line_copy = None;
    }

    pub(super) fn is_line_copy(&self, clipboard_text: &str) -> bool {
        self.last_line_copy.as_deref() == Some(clipboard_text)
    }

    /// Activates the tab already open on `path` in the focused group (adding it to the focused
    /// group if it is only open in the other group, sharing the underlying buffer), pinning it
    /// when asked. Returns `false` when no buffer exists for `path`.
    pub(super) fn activate_existing(&mut self, path: &str, pin: bool) -> bool {
        let Some(tab) = self.tab_mut(path) else {
            return false;
        };
        if pin {
            tab.unpinned = false;
        }
        let group = &mut self.groups[self.active_group];
        if !group.tabs.iter().any(|p| p == path) {
            group.tabs.push(path.to_string());
        }
        group.active_path = Some(path.to_string());
        true
    }

    /// Adds and activates a tab in the focused group. An unpinned one takes the place of the
    /// clean preview tab in the focused group; the replaced buffer is returned only if no other
    /// group still references it.
    pub(super) fn insert(&mut self, tab: EditorTab<B>, pin: bool) -> Option<EditorTab<B>> {
        let path = tab.path.clone();
        if !pin {
            let replace_pos = self.groups[self.active_group].tabs.iter().position(|p| {
                self.tabs
                    .iter()
                    .any(|t| t.path == *p && t.unpinned && !t.dirty)
            });
            if let Some(pos) = replace_pos {
                let old_path =
                    std::mem::replace(&mut self.groups[self.active_group].tabs[pos], path.clone());
                self.groups[self.active_group].active_path = Some(path.clone());
                let still_open_elsewhere = self
                    .groups
                    .iter()
                    .any(|g| g.tabs.iter().any(|p| p == &old_path));
                if still_open_elsewhere {
                    self.tabs.push(tab);
                    return None;
                }
                if let Some(buf_idx) = self.tabs.iter().position(|t| t.path == old_path) {
                    return Some(std::mem::replace(&mut self.tabs[buf_idx], tab));
                }
            }
        }
        self.groups[self.active_group].tabs.push(path.clone());
        self.groups[self.active_group].active_path = Some(path);
        self.tabs.push(tab);
        None
    }

    /// Opens `path` in a side-by-side editor group (creating the second group if only one exists).
    /// When the same file is split into both groups, both reference the shared [`EditorTab`].
    pub(super) fn split_tab_to_side(&mut self, path: &str, to_right: bool) -> bool {
        if self.tab(path).is_none() {
            return false;
        }
        let target_group = if self.groups.len() == 1 {
            if to_right {
                self.groups.push(EditorGroup::default());
                1
            } else {
                self.groups.insert(0, EditorGroup::default());
                0
            }
        } else if to_right {
            1
        } else {
            0
        };
        let target = &mut self.groups[target_group];
        if !target.tabs.iter().any(|p| p == path) {
            target.tabs.push(path.to_string());
        }
        target.active_path = Some(path.to_string());
        self.active_group = target_group;
        self.editor_split_collapsed = false;
        true
    }

    /// Moves `path` from `from_group` to `to_group`, collapsing `from_group` if it becomes empty.
    /// If `to_group == 1` and only one group exists, splits `path` into a new right group when
    /// `from_group` has at least two tabs.
    pub(super) fn move_tab_to_group(
        &mut self,
        from_group: usize,
        path: &str,
        mut to_group: usize,
    ) -> bool {
        if from_group >= self.groups.len() {
            return false;
        }
        if !self.groups[from_group].tabs.iter().any(|p| p == path) {
            return false;
        }
        if self.groups.len() == 1 {
            if self.groups[0].tabs.len() < 2 {
                return false;
            }
            if to_group == 0 {
                self.groups.insert(0, EditorGroup::default());
                let from_shifted = 1;
                Self::remove_path_from_group_slice(&mut self.groups[from_shifted], path);
                self.groups[0].tabs.push(path.to_string());
                self.groups[0].active_path = Some(path.to_string());
                self.active_group = 0;
                self.editor_split_collapsed = false;
                return true;
            }
            self.groups.push(EditorGroup::default());
            to_group = 1;
        }
        if to_group >= self.groups.len() || from_group == to_group {
            return false;
        }
        if !self.groups[to_group].tabs.iter().any(|p| p == path) {
            self.groups[to_group].tabs.push(path.to_string());
        }
        self.groups[to_group].active_path = Some(path.to_string());
        self.active_group = to_group;
        Self::remove_path_from_group_slice(&mut self.groups[from_group], path);
        if self.groups[from_group].tabs.is_empty() && self.groups.len() > 1 {
            self.groups.remove(from_group);
            self.active_group = 0;
            self.editor_split_collapsed = false;
        }
        true
    }

    /// Moves the active tab in the focused group to the other group (splitting right if only one
    /// group exists with at least two tabs).
    pub(super) fn move_active_tab_to_other_group(&mut self) -> bool {
        let Some(path) = self.active_path().map(str::to_string) else {
            return false;
        };
        let from = self.active_group;
        let to = if self.groups.len() == 2 { 1 - from } else { 1 };
        self.move_tab_to_group(from, &path, to)
    }

    /// Reorders `path` within `from_group` or moves it into `to_group` at `target_index`.
    /// Collapses `from_group` if moving across groups leaves it empty.
    pub(super) fn move_tab_to_index(
        &mut self,
        from_group: usize,
        path: &str,
        to_group: usize,
        target_index: usize,
    ) -> bool {
        if from_group >= self.groups.len() || to_group >= self.groups.len() {
            return false;
        }
        let Some(src_index) = self.groups[from_group].tabs.iter().position(|p| p == path) else {
            return false;
        };
        if from_group == to_group {
            let group = &mut self.groups[from_group];
            let len = group.tabs.len();
            let bounded = target_index.min(len);
            let final_index = if src_index < bounded {
                bounded.saturating_sub(1)
            } else {
                bounded
            };
            if final_index == src_index {
                return false;
            }
            let moved = group.tabs.remove(src_index);
            group.tabs.insert(final_index, moved);
            return true;
        }

        // Cross-group move at a specific index.
        let path_owned = path.to_string();
        let target = &mut self.groups[to_group];
        let mut insert_at = target_index.min(target.tabs.len());
        if let Some(existing_idx) = target.tabs.iter().position(|p| p == path) {
            target.tabs.remove(existing_idx);
            if existing_idx < insert_at {
                insert_at = insert_at.saturating_sub(1);
            }
            insert_at = insert_at.min(target.tabs.len());
        }
        target.tabs.insert(insert_at, path_owned.clone());
        target.active_path = Some(path_owned);
        self.active_group = to_group;

        Self::remove_path_from_group_slice(&mut self.groups[from_group], path);
        if self.groups[from_group].tabs.is_empty() && self.groups.len() > 1 {
            self.groups.remove(from_group);
            if self.active_group >= self.groups.len() {
                self.active_group = self.groups.len() - 1;
            } else if from_group < self.active_group {
                self.active_group -= 1;
            }
            self.editor_split_collapsed = false;
        }
        true
    }

    pub(super) fn group_tab_index(&self, group: usize, path: &str) -> Option<usize> {
        self.groups
            .get(group)
            .and_then(|g| g.tabs.iter().position(|p| p == path))
    }

    pub(super) fn tabs_to_right(&self, group: usize, path: &str) -> Vec<String> {
        let Some(g) = self.groups.get(group) else {
            return Vec::new();
        };
        let Some(idx) = g.tabs.iter().position(|p| p == path) else {
            return Vec::new();
        };
        g.tabs[idx + 1..].to_vec()
    }

    pub(super) fn other_tabs_in_group(&self, group: usize, keep_path: &str) -> Vec<String> {
        let Some(g) = self.groups.get(group) else {
            return Vec::new();
        };
        g.tabs
            .iter()
            .filter(|p| p.as_str() != keep_path)
            .cloned()
            .collect()
    }

    pub(super) fn push_closed_tab(&mut self, entry: ClosedTabEntry) {
        self.closed_tabs.retain(|e| e.path != entry.path);
        if self.closed_tabs.len() >= CLOSED_TABS_CAP {
            self.closed_tabs.pop_front();
        }
        self.closed_tabs.push_back(entry);
    }

    pub(super) fn pop_closed_tab(&mut self) -> Option<ClosedTabEntry> {
        self.closed_tabs.pop_back()
    }

    #[cfg(test)]
    pub(super) fn closed_tabs_len(&self) -> usize {
        self.closed_tabs.len()
    }

    pub(super) fn insert_at(&mut self, tab: EditorTab<B>, pin: bool, group: usize, index: usize) {
        let path = tab.path.clone();
        let target_group = group.min(self.groups.len().saturating_sub(1));
        let target = &mut self.groups[target_group];
        let insert_idx = index.min(target.tabs.len());
        target.tabs.insert(insert_idx, path.clone());
        target.active_path = Some(path);
        self.active_group = target_group;
        let mut tab = tab;
        if pin {
            tab.unpinned = false;
        }
        self.tabs.push(tab);
    }

    pub(super) fn queue_restore_state(&mut self, path: String, state: PersistedTabState) {
        self.pending_restore_states.insert(path, state);
    }

    pub(super) fn take_restore_state(&mut self, path: &str) -> Option<PersistedTabState> {
        self.pending_restore_states.remove(path)
    }

    pub(super) fn mark_restoring(&mut self, path: &str) {
        self.restoring_paths.insert(path.to_string());
    }

    pub(super) fn take_restoring(&mut self, path: &str) -> bool {
        self.restoring_paths.remove(path)
    }

    pub(super) fn snapshot_session(
        &self,
        tab_states: BTreeMap<String, PersistedTabState>,
    ) -> PersistedCodeSession {
        let tabs: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
        let groups: Vec<PersistedEditorGroup> = self
            .groups
            .iter()
            .filter(|g| !g.tabs.is_empty())
            .map(|g| PersistedEditorGroup {
                tabs: g.tabs.clone(),
                active_path: g.active_path.clone(),
            })
            .collect();
        let active_group = if groups.is_empty() {
            0
        } else {
            self.active_group.min(groups.len() - 1)
        };
        let active_path = self.active_path().map(str::to_string);
        PersistedCodeSession {
            tabs,
            active_path,
            groups,
            active_group,
            editor_split_ratio: self.editor_split_ratio,
            tab_states,
        }
    }

    /// Applies persisted editor groups, active tab, and split divider ratio after all target
    /// tabs have been opened (silently ignoring any path that failed to load).
    pub(super) fn apply_restored_layout(&mut self, session: &PersistedCodeSession) {
        self.set_editor_split_ratio(session.editor_split_ratio);
        let open_paths: BTreeSet<&str> = self.tabs.iter().map(|t| t.path.as_str()).collect();
        if open_paths.is_empty() {
            self.groups = vec![EditorGroup::default()];
            self.active_group = 0;
            self.editor_split_collapsed = false;
            return;
        }
        let mut restored_groups: Vec<EditorGroup> = Vec::new();
        for g in session.groups.iter().take(2) {
            let tabs: Vec<String> = g
                .tabs
                .iter()
                .filter(|p| open_paths.contains(p.as_str()))
                .cloned()
                .collect();
            if tabs.is_empty() {
                continue;
            }
            let active_path = g
                .active_path
                .as_deref()
                .filter(|p| tabs.iter().any(|t| t == p))
                .or_else(|| tabs.first().map(String::as_str))
                .map(str::to_string);
            restored_groups.push(EditorGroup { tabs, active_path });
        }
        if restored_groups.is_empty() {
            let tabs: Vec<String> = self.tabs.iter().map(|t| t.path.clone()).collect();
            let active_path = session
                .active_path
                .as_deref()
                .filter(|p| tabs.iter().any(|t| t == p))
                .or_else(|| tabs.first().map(String::as_str))
                .map(str::to_string);
            restored_groups.push(EditorGroup { tabs, active_path });
        }
        // Preserve any open tab not listed in the persisted groups.
        let listed: BTreeSet<String> = restored_groups
            .iter()
            .flat_map(|g| g.tabs.iter().cloned())
            .collect();
        for tab in &self.tabs {
            if !listed.contains(&tab.path) {
                restored_groups[0].tabs.push(tab.path.clone());
            }
        }
        self.groups = restored_groups;
        self.active_group = session
            .active_group
            .min(self.groups.len().saturating_sub(1));
        self.editor_split_collapsed = false;
    }

    fn remove_path_from_group_slice(group: &mut EditorGroup, path: &str) -> bool {
        let Some(index) = group.tabs.iter().position(|p| p == path) else {
            return false;
        };
        group.tabs.remove(index);
        if group.active_path.as_deref() == Some(path) {
            group.active_path = group.tabs.get(index).or_else(|| group.tabs.last()).cloned();
        }
        true
    }

    /// Closes `path` from a single editor group. Collapses the group if it becomes empty and
    /// another group remains. Returns the underlying [`EditorTab`] only when no group still
    /// holds `path`.
    pub(super) fn remove_from_group(&mut self, group: usize, path: &str) -> Option<EditorTab<B>> {
        if group >= self.groups.len() {
            return None;
        }
        if !Self::remove_path_from_group_slice(&mut self.groups[group], path) {
            return None;
        }
        if self.groups[group].tabs.is_empty() && self.groups.len() > 1 {
            self.groups.remove(group);
            if self.active_group >= self.groups.len() {
                self.active_group = self.groups.len() - 1;
            } else if group < self.active_group {
                self.active_group -= 1;
            }
            self.editor_split_collapsed = false;
        }
        let still_open = self.groups.iter().any(|g| g.tabs.iter().any(|p| p == path));
        if still_open {
            None
        } else {
            let index = self.tabs.iter().position(|tab| tab.path == path)?;
            Some(self.tabs.remove(index))
        }
    }

    /// Closes the tab on `path` across all groups, collapsing any group that becomes empty.
    pub(super) fn remove(&mut self, path: &str) -> Option<EditorTab<B>> {
        for group in &mut self.groups {
            Self::remove_path_from_group_slice(group, path);
        }
        let mut idx = 0;
        while idx < self.groups.len() && self.groups.len() > 1 {
            if self.groups[idx].tabs.is_empty() {
                self.groups.remove(idx);
                if self.active_group >= self.groups.len() {
                    self.active_group = self.groups.len() - 1;
                } else if idx < self.active_group {
                    self.active_group -= 1;
                }
            } else {
                idx += 1;
            }
        }
        if self.groups.len() == 1 {
            self.editor_split_collapsed = false;
        }
        let index = self.tabs.iter().position(|tab| tab.path == path)?;
        Some(self.tabs.remove(index))
    }

    /// Where Next (`forward`) or Previous tab goes within the focused group, wrapping around.
    /// None with fewer than two tabs in the focused group.
    pub(super) fn adjacent_index(&self, forward: bool) -> Option<usize> {
        let group = &self.groups[self.active_group];
        let len = group.tabs.len();
        if len < 2 {
            return None;
        }
        let current = group
            .active_path
            .as_deref()
            .and_then(|path| group.tabs.iter().position(|p| p == path))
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
            .filter(|tab| (tab.dirty || tab.deleted_on_disk) && !tab.binary && !tab.truncated)
            .map(|tab| tab.path.clone())
            .collect()
    }

    /// Dirty text buffers safe to Auto Save (skips binary, truncated, loading, and externally
    /// modified or deleted files so Auto Save never silently clobbers concurrent edits).
    pub(super) fn autosave_paths(&self) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|tab| {
                tab.dirty
                    && !tab.loading
                    && !tab.binary
                    && !tab.truncated
                    && !tab.externally_modified
                    && !tab.deleted_on_disk
                    && tab.has_text_buffer()
            })
            .map(|tab| tab.path.clone())
            .collect()
    }

    /// The tabs without unsaved changes, other than `keep`: what Close others and Close all close.
    #[cfg(test)]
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
            .filter(|tab| !tab.loading && !tab.binary && !tab.preview_capability.is_preview_only())
            .map(|tab| (tab.path.clone(), tab.saved_content.clone()))
            .collect()
    }

    /// The loaded preview-only raster image tabs to compare with the disk.
    pub(super) fn raster_tabs_to_check(&self) -> Vec<(String, Option<(u64, u64)>)> {
        self.tabs
            .iter()
            .filter(|tab| !tab.loading && tab.preview_capability.is_preview_only())
            .map(|tab| (tab.path.clone(), tab.content_fingerprint))
            .collect()
    }

    /// Applies the outcome of a disk check made against `checked`.
    ///
    /// Clean buffers that changed on disk return [`DiskReloadAction::SilentReload`] without
    /// setting `externally_modified`; dirty buffers keep user edits and set `externally_modified`.
    pub(super) fn apply_disk_check(
        &mut self,
        path: &str,
        checked: &str,
        outcome: DiskCheckOutcome,
    ) -> DiskReloadAction {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.path == path && !tab.loading && tab.saved_content == checked)
        else {
            return DiskReloadAction::None;
        };
        match outcome {
            DiskCheckOutcome::Deleted => {
                let changed = !tab.deleted_on_disk || tab.externally_modified;
                tab.deleted_on_disk = true;
                tab.externally_modified = false;
                if changed {
                    DiskReloadAction::NotifyOnly
                } else {
                    DiskReloadAction::None
                }
            }
            DiskCheckOutcome::Modified => {
                if !tab.dirty {
                    tab.deleted_on_disk = false;
                    tab.externally_modified = false;
                    DiskReloadAction::SilentReload
                } else {
                    let changed = !tab.externally_modified || tab.deleted_on_disk;
                    tab.externally_modified = true;
                    tab.deleted_on_disk = false;
                    if changed {
                        DiskReloadAction::NotifyOnly
                    } else {
                        DiskReloadAction::None
                    }
                }
            }
            DiskCheckOutcome::Unchanged => {
                let changed = tab.externally_modified || tab.deleted_on_disk;
                tab.externally_modified = false;
                tab.deleted_on_disk = false;
                if changed {
                    DiskReloadAction::NotifyOnly
                } else {
                    DiskReloadAction::None
                }
            }
        }
    }

    /// Takes the answer of a disk check made against `checked`. True when the tab changed.
    #[cfg(test)]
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

    /// Whether the SSH fallback poller should run on `tick` (every 2 seconds when `oxide-remote`
    /// folder watch is unavailable and at least one tab is open).
    pub(super) fn should_poll_ssh_fallback(
        &self,
        is_ssh: bool,
        has_watcher: bool,
        tick: u32,
    ) -> bool {
        const SSH_FALLBACK_POLL_TICKS: u32 = 8;
        is_ssh
            && !has_watcher
            && !self.tabs.is_empty()
            && tick > 0
            && tick.is_multiple_of(SSH_FALLBACK_POLL_TICKS)
    }

    /// The folders holding open files and embedded local Markdown images, relative to the root.
    pub(super) fn watched_folders(&self) -> Vec<String> {
        let mut folders = Vec::new();
        for tab in &self.tabs {
            let folder = tab
                .path
                .rsplit_once('/')
                .map(|(folder, _)| folder.to_string())
                .unwrap_or_default();
            folders.push(folder);
            for img_path in tab.preview_state.markdown_images.keys() {
                let img_folder = img_path
                    .rsplit_once('/')
                    .map(|(folder, _)| folder.to_string())
                    .unwrap_or_default();
                folders.push(img_folder);
            }
        }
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

    pub(super) fn rename(&self) -> Option<&RenameState<I>> {
        self.rename.as_ref()
    }

    pub(super) fn open_rename(&mut self, rel_path: String, position: Position, input: I) {
        self.rename = Some(RenameState {
            rel_path,
            position,
            input,
        });
    }

    /// Ends the rename, to commit or to cancel it.
    pub(super) fn take_rename(&mut self) -> Option<RenameState<I>> {
        self.rename.take()
    }

    pub(super) fn signature_help(&self) -> Option<&SignatureHelpState> {
        self.signature_help.as_ref()
    }

    /// Numbers a new signature request; only the latest one gets to answer.
    pub(super) fn begin_signature_request(&mut self) -> u64 {
        self.signature_help_seq = self.signature_help_seq.wrapping_add(1);
        self.signature_help_seq
    }

    /// Shows the answer to request `seq`, asked at `cursor` of `path`, or closes the popup when
    /// there is no signature. A superseded request, or one of a tab no longer active, is dropped.
    /// True when the popup changed.
    pub(super) fn receive_signature_help(
        &mut self,
        seq: u64,
        path: &str,
        cursor: usize,
        help: Option<SignatureHelp>,
    ) -> bool {
        if self.signature_help_seq != seq || self.active_path() != Some(path) {
            return false;
        }
        match help {
            Some(help) if !help.signatures.is_empty() => {
                let active_signature =
                    help.active_signature
                        .unwrap_or(0)
                        .min((help.signatures.len() - 1) as u32) as usize;
                self.signature_help = Some(SignatureHelpState {
                    path: path.to_string(),
                    cursor_offset: cursor,
                    help,
                    active_signature,
                });
                true
            }
            _ => self.dismiss_signature_help(),
        }
    }

    /// True when there was a popup to close.
    pub(super) fn dismiss_signature_help(&mut self) -> bool {
        self.signature_help.take().is_some()
    }

    /// Moves `delta` overloads along, wrapping around.
    pub(super) fn cycle_signature_overload(&mut self, delta: isize) -> bool {
        match &mut self.signature_help {
            Some(sig) if !sig.help.signatures.is_empty() => {
                let len = sig.help.signatures.len() as isize;
                sig.active_signature =
                    ((sig.active_signature as isize + delta).rem_euclid(len)) as usize;
                true
            }
            _ => false,
        }
    }

    /// The cursor of `path` moved to `cursor`: closes its popup once outside every call.
    pub(super) fn signature_cursor_moved(
        &mut self,
        path: &str,
        cursor: usize,
        text: &Rope,
    ) -> bool {
        let left = self.signature_help.as_ref().is_some_and(|sig| {
            sig.path == path
                && self.active_path() == Some(path)
                && cursor != sig.cursor_offset
                && !is_inside_call(text, cursor)
        });
        left && self.dismiss_signature_help()
    }

    /// Follows the cursor while the popup of `path` stays open through an edit.
    pub(super) fn follow_signature_cursor(&mut self, path: &str, cursor: usize) {
        if let Some(sig) = &mut self.signature_help
            && sig.path == path
        {
            sig.cursor_offset = cursor;
        }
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
