//! Live, read-only Git gutter markers, change navigation, inline diff peek,
//! and atomic undoable single-hunk revert for the Code workspace.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    GutterDecoration, LineDecoration, LineDecorationProvider, OverviewRulerDecoration,
    OverviewRulerLane, Position as EditorPosition, Rope, RopeExt as _,
};
use gpui_kit::component::{
    ActiveTheme as _, IconName, IconNamed as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, EntityInputHandler as _, Hsla, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, Styled as _, Window, div, px,
};
use lsp_types::DiagnosticSeverity as LspSeverity;
use oxide_code::git_diff::{
    DiffHunk, DiffHunkKind, compute_diff_hunks, compute_revert_hunk_edit, format_hunk_peek_lines,
    hunk_at_line, next_hunk_index,
};
use oxide_code::indentation::byte_range_to_utf16;
use oxide_core::GitFileStatus;
use oxide_ui::shortcuts::{NextChange, PeekDiffHunk, PreviousChange, RevertHunk};
use oxide_ui::theme::{OxidePalette, OxideTheme};

use super::{CodeWorkbenchView, run_core};

/// How long typing pauses before a keystroke-triggered Git recompute runs.
const GIT_HUNKS_DEBOUNCE_MS: u64 = 150;

/// State for the active inline diff peek bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffPeekState {
    pub path: String,
    pub hunk_index: usize,
}

/// Supplies diagnostic severity icons in `GutterColumn::Icons`, keeping diagnostics
/// in a dedicated lane that is never obscured by Git gutter bars (`GutterColumn::Decorations`).
pub(super) struct DiagnosticsGutterProvider {
    entries: BTreeMap<usize, (SharedString, Hsla)>,
}

impl DiagnosticsGutterProvider {
    pub(super) fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    pub(super) fn from_diagnostics(
        diags: &[lsp_types::Diagnostic],
        danger: Hsla,
        warning: Hsla,
        info: Hsla,
    ) -> Self {
        let mut entries: BTreeMap<usize, (u8, SharedString, Hsla)> = BTreeMap::new();
        for diag in diags {
            let line = diag.range.start.line as usize;
            let (rank, icon, color) = match diag.severity.unwrap_or(LspSeverity::INFORMATION) {
                LspSeverity::ERROR => (0, IconName::CircleX.path(), danger),
                LspSeverity::WARNING => (1, IconName::TriangleAlert.path(), warning),
                _ => (2, IconName::Info.path(), info),
            };
            entries
                .entry(line)
                .and_modify(|existing| {
                    if rank < existing.0 {
                        *existing = (rank, icon.clone(), color);
                    }
                })
                .or_insert((rank, icon, color));
        }
        Self {
            entries: entries
                .into_iter()
                .map(|(line, (_, icon, color))| (line, (icon, color)))
                .collect(),
        }
    }
}

impl LineDecorationProvider for DiagnosticsGutterProvider {
    fn line_decorations(&self, rows: Range<usize>, _cx: &App) -> Vec<LineDecoration> {
        self.entries
            .range(rows)
            .map(|(&row, (icon, color))| {
                LineDecoration::new(row).with_gutter_icon(icon.clone(), *color)
            })
            .collect()
    }

    fn has_gutter_icons(&self) -> bool {
        !self.entries.is_empty()
    }
}

/// Semantic color for a Git status badge / tab tint.
pub fn git_status_color(status: GitFileStatus, p: OxidePalette) -> Hsla {
    match status {
        GitFileStatus::Modified => p.warning,
        GitFileStatus::Added | GitFileStatus::Untracked => p.success,
        GitFileStatus::Deleted | GitFileStatus::Conflicted => p.danger,
        GitFileStatus::Ignored => p.text_muted,
    }
}

/// Builds Git gutter bar decorations (`GutterColumn::Decorations`) and left-lane
/// overview ruler marks (`OverviewRulerLane::Left`) from diff hunks.
pub fn build_git_gutter_decorations(
    hunks: &[DiffHunk],
    rope: &Rope,
    added_color: Hsla,
    modified_color: Hsla,
    deleted_color: Hsla,
) -> (Vec<GutterDecoration>, Vec<OverviewRulerDecoration>) {
    let line_count = rope.lines_len();
    if line_count == 0 || hunks.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut gutter = Vec::with_capacity(hunks.len());
    let mut overview = Vec::with_capacity(hunks.len());

    for hunk in hunks {
        match hunk.kind {
            DiffHunkKind::Added | DiffHunkKind::Modified => {
                if hunk.new_lines.is_empty() || hunk.new_start >= line_count {
                    continue;
                }
                let start_row = hunk.new_start;
                let end_row = (hunk.new_start + hunk.new_lines.len() - 1).min(line_count - 1);
                let start = rope.line_start_offset(start_row);
                let end = rope.line_end_offset(end_row).max(start);
                let range = start..end;
                let color = if hunk.kind == DiffHunkKind::Added {
                    added_color
                } else {
                    modified_color
                };
                gutter.push(
                    GutterDecoration::new(range.clone())
                        .with_color(color)
                        .with_folded_color(color),
                );
                overview.push(
                    OverviewRulerDecoration::new(range)
                        .with_lane(OverviewRulerLane::Left)
                        .with_color(color),
                );
            }
            DiffHunkKind::Deleted => {
                let offset = if hunk.new_start >= line_count {
                    rope.len()
                } else {
                    rope.line_start_offset(hunk.new_start)
                };
                let range = offset..offset;
                gutter.push(
                    GutterDecoration::new(range.clone())
                        .with_color(deleted_color)
                        .with_folded_color(deleted_color),
                );
                overview.push(
                    OverviewRulerDecoration::new(range)
                        .with_lane(OverviewRulerLane::Left)
                        .with_color(deleted_color),
                );
            }
        }
    }

    (gutter, overview)
}

impl CodeWorkbenchView {
    /// Updates the cached per-file Git statuses (e.g. pushed from `FilesView`).
    pub fn set_git_statuses(
        &mut self,
        statuses: HashMap<String, GitFileStatus>,
        cx: &mut Context<Self>,
    ) {
        self.git_statuses = statuses;
        let untracked_paths: Vec<String> = self
            .model
            .tabs_mut()
            .iter_mut()
            .filter_map(|tab| {
                tab.git_status = self.git_statuses.get(&tab.path).copied();
                (tab.git_status == Some(GitFileStatus::Untracked)).then(|| tab.path.clone())
            })
            .collect();
        for path in untracked_paths {
            self.recompute_tab_git_hunks(&path, cx);
        }
        self.refresh_all_tabs_git(cx);
        cx.notify();
    }

    /// Returns the Git status for `rel_path`, if any.
    pub fn git_status_for(&self, rel_path: &str) -> Option<GitFileStatus> {
        self.git_statuses.get(rel_path).copied()
    }

    /// Sets the active tab's `HEAD` baseline content and recomputes its diff hunks
    /// and gutter markers immediately (useful for tests and instant updates).
    pub fn set_active_git_head_content(&mut self, head: Option<String>, cx: &mut Context<Self>) {
        let Some(path) = self.model.active_path().map(str::to_string) else {
            return;
        };
        if let Some(tab) = self.model.tab_mut(&path) {
            tab.git_head_content = head;
        }
        self.recompute_tab_git_hunks(&path, cx);
    }

    /// Returns the active tab's computed diff hunks.
    pub fn active_git_hunks(&self) -> &[DiffHunk] {
        self.active_tab()
            .map(|t| t.git_hunks.as_slice())
            .unwrap_or(&[])
    }

    /// Returns the byte ranges currently painted in the active tab's Git gutter lane.
    pub fn active_git_gutter_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.active_tab()
            .map(|t| t.buffer.git_gutter_decorations.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Returns the currently open inline diff peek state, if any.
    pub fn active_diff_peek(&self) -> Option<&DiffPeekState> {
        self.diff_peek.as_ref()
    }

    /// Refreshes the `HEAD` baseline and working-tree status for `rel_path` in the background.
    pub(super) fn refresh_tab_git(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(project_id) = self.project_id else {
            // Folder/SSH tabs fall back cleanly to no Git gutter when no Project is attached.
            return;
        };
        let path_owned = rel_path.to_string();
        let path_for_work = path_owned.clone();
        run_core(
            cx,
            move |core| core.git_head_content(project_id, &path_for_work),
            move |this, result, cx| {
                if let Ok(head) = result {
                    if let Some(tab) = this.model.tab_mut(&path_owned) {
                        tab.git_head_content = head;
                    }
                    this.recompute_tab_git_hunks(&path_owned, cx);
                }
            },
        )
        .detach();
    }

    /// Refreshes Git `HEAD` baselines for all open tabs (e.g. after save or disk/Git change).
    pub(super) fn refresh_all_tabs_git(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.model.tabs().iter().map(|t| t.path.clone()).collect();
        for path in paths {
            self.refresh_tab_git(&path, cx);
        }
    }

    /// Schedules [`Self::recompute_tab_git_hunks`] for `rel_path` once typing settles, replacing
    /// any edit still waiting. Use it only from `InputEvent::Change`; baseline loads and saves
    /// recompute synchronously so gutter markers are right the moment they happen.
    pub(super) fn recompute_tab_git_hunks_debounced(
        &mut self,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_idx) = self.model.tabs().iter().position(|t| t.path == rel_path) else {
            return;
        };
        let path = rel_path.to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(GIT_HUNKS_DEBOUNCE_MS))
                .await;
            let _updated = this.update(cx, |this, cx| {
                if let Some(tab) = this.model.tab_mut(&path) {
                    tab.buffer.git_hunks_task = None;
                }
                this.recompute_tab_git_hunks(&path, cx);
            });
        });
        // Assigning over the slot drops the previous task, cancelling the edit still waiting.
        self.model.tabs_mut()[tab_idx].buffer.git_hunks_task = Some(task);
    }

    /// Recomputes diff hunks and repaints Git gutter / overview ruler decorations for `rel_path`.
    pub(super) fn recompute_tab_git_hunks(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let palette = OxideTheme::read(cx).palette;
        let show_gutter = self.settings.git_gutter;
        let Some(tab) = self.model.tab_mut(rel_path) else {
            return;
        };
        // This run already sees the newest text and baseline, so a queued keystroke edit is stale.
        tab.buffer.git_hunks_task = None;
        if !tab.has_text_buffer() {
            tab.git_hunks.clear();
            tab.buffer.git_gutter_decorations.set(Vec::new(), cx);
            tab.buffer.git_overview_decorations.set(Vec::new(), cx);
            return;
        }

        let (rope, text) = {
            let s = tab.buffer.editor_state.read(cx);
            (s.text().clone(), s.text().to_string())
        };
        let is_untracked = tab.git_status == Some(GitFileStatus::Untracked);
        let hunks = if tab.git_head_content.is_some() || is_untracked {
            compute_diff_hunks(tab.git_head_content.as_deref(), &text)
        } else {
            Vec::new()
        };
        let hunk_count = hunks.len();
        tab.git_hunks = hunks;

        if show_gutter {
            let (gutter, overview) = build_git_gutter_decorations(
                &tab.git_hunks,
                &rope,
                palette.success,
                palette.text_accent,
                palette.danger,
            );
            tab.buffer.git_gutter_decorations.set(gutter, cx);
            tab.buffer.git_overview_decorations.set(overview, cx);
        } else {
            tab.buffer.git_gutter_decorations.set(Vec::new(), cx);
            tab.buffer.git_overview_decorations.set(Vec::new(), cx);
        }

        if let Some(peek) = self.diff_peek.as_mut()
            && peek.path == rel_path
        {
            if hunk_count == 0 {
                self.diff_peek = None;
            } else if peek.hunk_index >= hunk_count {
                peek.hunk_index = hunk_count - 1;
            }
        }
        cx.notify();
    }

    /// Repaints Git gutter decorations for all open tabs (e.g. after toggling Settings › Code).
    pub(super) fn sync_all_tabs_git_gutter(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.model.tabs().iter().map(|t| t.path.clone()).collect();
        for path in paths {
            self.recompute_tab_git_hunks(&path, cx);
        }
    }

    pub fn on_next_change_action(
        &mut self,
        _: &NextChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.jump_to_change(true, window, cx);
    }

    pub fn on_previous_change_action(
        &mut self,
        _: &PreviousChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.jump_to_change(false, window, cx);
    }

    pub fn on_peek_diff_hunk_action(
        &mut self,
        _: &PeekDiffHunk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, line)) = self.active_tab().map(|t| {
            let line = t.buffer.editor_state.read(cx).cursor_position().line as usize;
            (t.path.clone(), line)
        }) else {
            return;
        };
        if !self.open_diff_peek_at_line(&path, line, window, cx) {
            self.jump_to_change(true, window, cx);
        }
    }

    pub fn on_revert_hunk_action(
        &mut self,
        _: &RevertHunk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(peek) = self.diff_peek.clone() {
            self.revert_diff_hunk(&peek.path, peek.hunk_index, window, cx);
            return;
        }
        let Some((path, line, hunks)) = self.active_tab().map(|t| {
            let line = t.buffer.editor_state.read(cx).cursor_position().line as usize;
            (t.path.clone(), line, t.git_hunks.clone())
        }) else {
            return;
        };
        if let Some(idx) = hunk_at_line(&hunks, line) {
            self.revert_diff_hunk(&path, idx, window, cx);
        }
    }

    fn jump_to_change(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, cur_line, hunks)) = self.active_tab().map(|t| {
            let line = t.buffer.editor_state.read(cx).cursor_position().line as usize;
            (t.path.clone(), line, t.git_hunks.clone())
        }) else {
            return;
        };
        let Some(target_idx) = next_hunk_index(&hunks, cur_line, forward) else {
            return;
        };
        let target_line = hunks[target_idx].new_start as u32;
        if let Some(tab) = self.model.tab(&path) {
            let editor = tab.buffer.editor_state.clone();
            editor.update(cx, |s, cx| {
                let pos = EditorPosition::new(target_line, 0);
                s.unfold_at(pos, cx);
                s.set_cursor_position(pos, window, cx);
                s.focus(window, cx);
            });
        }
        if self.diff_peek.as_ref().is_some_and(|p| p.path == path) {
            self.diff_peek = Some(DiffPeekState {
                path,
                hunk_index: target_idx,
            });
        }
        cx.notify();
    }

    /// Opens the inline diff peek for the hunk covering `line` (0-based), returning
    /// `true` if a hunk was found.
    pub fn open_diff_peek_at_line(
        &mut self,
        rel_path: &str,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(idx) = self
            .model
            .tab(rel_path)
            .and_then(|t| hunk_at_line(&t.git_hunks, line))
        else {
            return false;
        };
        self.diff_peek = Some(DiffPeekState {
            path: rel_path.to_string(),
            hunk_index: idx,
        });
        if let Some(tab) = self.model.tab(rel_path) {
            let target_line = tab.git_hunks[idx].new_start as u32;
            tab.buffer.editor_state.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(target_line, 0), window, cx);
            });
        }
        cx.notify();
        true
    }

    /// Dismisses the inline diff peek bar.
    pub fn close_diff_peek(&mut self, cx: &mut Context<Self>) {
        if self.diff_peek.take().is_some() {
            cx.notify();
        }
    }

    /// Reverts a single diff hunk in one undoable editor transaction.
    pub fn revert_diff_hunk(
        &mut self,
        rel_path: &str,
        hunk_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((editor, current, hunk)) = self.model.tab(rel_path).and_then(|t| {
            let hunk = t.git_hunks.get(hunk_index)?.clone();
            let current = t.buffer.editor_state.read(cx).value().to_string();
            Some((t.buffer.editor_state.clone(), current, hunk))
        }) else {
            return false;
        };
        let Some(edit) = compute_revert_hunk_edit(&current, &hunk) else {
            return false;
        };
        editor.update(cx, |s, cx| {
            let utf16 = byte_range_to_utf16(&current, edit.byte_range);
            s.begin_undo_group();
            s.replace_text_in_range(Some(utf16), &edit.replacement, window, cx);
            s.set_selected_range(edit.new_selection, cx);
            s.end_undo_group();
            s.focus(window, cx);
        });
        self.recompute_tab_git_hunks(rel_path, cx);
        true
    }

    /// Renders the compact inline diff peek bar when active on the current tab.
    pub(super) fn render_diff_peek_bar(
        &self,
        p: OxidePalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let peek = self.diff_peek.as_ref()?;
        let active_path = self.model.active_path()?;
        if peek.path != active_path {
            return None;
        }
        let tab = self.model.tab(active_path)?;
        let hunk = tab.git_hunks.get(peek.hunk_index)?;
        let total = tab.git_hunks.len();
        let hunk_idx = peek.hunk_index;
        let path_for_revert = peek.path.clone();
        let peek_lines = format_hunk_peek_lines(hunk);
        let theme = cx.theme();

        let accent = match hunk.kind {
            DiffHunkKind::Added => p.success,
            DiffHunkKind::Modified => p.text_accent,
            DiffHunkKind::Deleted => p.danger,
        };
        let header_text = format!(
            "{} · Line {} ({}/{})",
            hunk.kind_label(),
            hunk.new_start + 1,
            hunk_idx + 1,
            total
        );

        Some(
            v_flex()
                .id("git-diff-peek-bar")
                .w_full()
                .flex_none()
                .bg(p.elevated)
                .border_b_1()
                .border_color(accent)
                .child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(div().w_2().h_2().rounded_full().bg(accent))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(SharedString::from(header_text)),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("diff-peek-prev")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ChevronUp)
                                        .tooltip("Previous Change (Shift+Alt+F5)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.jump_to_change(false, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("diff-peek-next")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ChevronDown)
                                        .tooltip("Next Change (Alt+F5)")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.jump_to_change(true, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("diff-peek-revert")
                                        .ghost()
                                        .xsmall()
                                        .label("Revert Hunk")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.revert_diff_hunk(
                                                &path_for_revert,
                                                hunk_idx,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("diff-peek-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_diff_peek(cx);
                                        })),
                                ),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .max_h(px(160.))
                        .overflow_hidden()
                        .py_1()
                        .children(peek_lines.into_iter().take(12).map(|(prefix, line)| {
                            let (bg, fg) = if prefix == '-' {
                                (p.danger.opacity(0.12), p.danger)
                            } else {
                                (p.success.opacity(0.12), p.success)
                            };
                            h_flex()
                                .w_full()
                                .px_3()
                                .gap_2()
                                .bg(bg)
                                .text_xs()
                                .font_family(SharedString::from("JetBrains Mono"))
                                .child(div().w_3().text_color(fg).child(prefix.to_string()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(theme.foreground)
                                        .child(SharedString::from(line)),
                                )
                        })),
                )
                .into_any_element(),
        )
    }
}
