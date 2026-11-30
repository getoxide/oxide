//! Sidebar Files view: lazy directory tree, inline file creation, and reveal/copy actions.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window, div,
    px,
};
use oxide_core::FileEntry;

use crate::bridge::run_core;

#[derive(Clone)]
struct FlattenedRow {
    entry: FileEntry,
    depth: usize,
}

type BackCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type OpenFileCallback = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;

/// Sidebar Files view for the currently selected Project.
pub struct FilesView {
    project_id: Option<u32>,
    project_name: String,
    root_path: Option<String>,
    expanded: BTreeSet<String>,
    entries: BTreeMap<String, Vec<FileEntry>>,
    loading_dirs: BTreeSet<String>,
    selected_path: Option<String>,
    new_file_parent: Option<String>,
    new_file_input: Option<Entity<InputState>>,
    _new_file_sub: Option<Subscription>,
    error: Option<String>,
    focus_handle: FocusHandle,
    on_back_to_terminals: BackCallback,
    on_open_file: OpenFileCallback,
}

impl FilesView {
    pub fn new(
        project_id: Option<u32>,
        project_name: String,
        root_path: Option<String>,
        on_back_to_terminals: BackCallback,
        on_open_file: OpenFileCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            project_id,
            project_name,
            root_path,
            expanded: BTreeSet::new(),
            entries: BTreeMap::new(),
            loading_dirs: BTreeSet::new(),
            selected_path: None,
            new_file_parent: None,
            new_file_input: None,
            _new_file_sub: None,
            error: None,
            focus_handle: cx.focus_handle(),
            on_back_to_terminals,
            on_open_file,
        };
        if project_id.is_some() {
            view.load_dir(String::new(), cx);
        }
        view
    }

    pub fn set_project(
        &mut self,
        project_id: Option<u32>,
        project_name: String,
        root_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.project_id == project_id && self.project_name == project_name {
            return;
        }
        self.project_id = project_id;
        self.project_name = project_name;
        self.root_path = root_path;
        self.expanded.clear();
        self.entries.clear();
        self.loading_dirs.clear();
        self.selected_path = None;
        self.cancel_new_file(cx);
        self.error = None;
        if project_id.is_some() {
            self.load_dir(String::new(), cx);
        }
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.project_id.is_none() {
            return;
        }
        let mut dirs_to_reload: Vec<String> = vec![String::new()];
        dirs_to_reload.extend(self.expanded.iter().cloned());
        for dir in dirs_to_reload {
            self.load_dir(dir, cx);
        }
    }

    fn load_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        let Some(project_id) = self.project_id else {
            return;
        };
        if !self.loading_dirs.insert(dir.clone()) {
            return;
        }
        self.error = None;
        cx.notify();

        let dir_for_work = dir.clone();
        run_core(
            cx,
            move |core| core.list_dir(project_id, &dir_for_work),
            move |this, result, cx| {
                this.loading_dirs.remove(&dir);
                if this.project_id != Some(project_id) {
                    return;
                }
                match result {
                    Ok(mut items) => {
                        items.sort_by(|a, b| {
                            b.is_dir
                                .cmp(&a.is_dir)
                                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                        });
                        this.entries.insert(dir, items);
                    }
                    Err(err) => {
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
        if self.project_id.is_none() {
            return;
        }
        let parent = self.active_parent_dir();
        if !parent.is_empty() {
            self.expanded.insert(parent.clone());
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("path/to/file.rs"));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.commit_new_file(window, cx);
            }
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        self.new_file_parent = Some(parent);
        self.new_file_input = Some(input);
        self._new_file_sub = Some(sub);
        self.error = None;
        cx.notify();
    }

    fn cancel_new_file(&mut self, cx: &mut Context<Self>) {
        self.new_file_parent = None;
        self.new_file_input = None;
        self._new_file_sub = None;
        cx.notify();
    }

    fn commit_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project_id) = self.project_id else {
            return;
        };
        let Some(input) = self.new_file_input.clone() else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            self.cancel_new_file(cx);
            return;
        }
        let rel = match self.new_file_parent.as_deref() {
            Some(parent) if !parent.is_empty() && !raw.contains('/') => {
                format!("{parent}/{raw}")
            }
            _ => raw,
        };
        let on_open_file = Rc::clone(&self.on_open_file);
        self.cancel_new_file(cx);

        let rel_for_work = rel.clone();
        run_core(
            cx,
            move |core| core.create_file(project_id, &rel_for_work),
            move |this, result, cx| match result {
                Ok(()) => {
                    let parent = rel
                        .rsplit_once('/')
                        .map(|(p, _)| p.to_string())
                        .unwrap_or_default();
                    this.selected_path = Some(rel.clone());
                    if !parent.is_empty() {
                        this.expanded.insert(parent.clone());
                    }
                    this.load_dir(parent, cx);
                    this.error = Some(format!("Created {rel}"));
                    cx.notify();
                }
                Err(err) => {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
        let _ = (window, on_open_file);
    }

    fn reveal_project(&mut self, cx: &mut Context<Self>) {
        let Some(project_id) = self.project_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.reveal_in_finder(project_id),
            |this, result, cx| {
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn copy_entry_path(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let full = match &self.root_path {
            Some(root) if !rel_path.is_empty() => format!("{root}/{rel_path}"),
            Some(root) => root.clone(),
            None => rel_path.to_string(),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(full));
    }

    fn flattened_rows(&self) -> Vec<FlattenedRow> {
        let mut out = Vec::new();
        self.collect_rows("", 0, &mut out);
        out
    }

    fn collect_rows(&self, dir: &str, depth: usize, out: &mut Vec<FlattenedRow>) {
        let Some(items) = self.entries.get(dir) else {
            return;
        };
        for entry in items {
            let path = entry.path.clone();
            let is_dir = entry.is_dir;
            out.push(FlattenedRow {
                entry: entry.clone(),
                depth,
            });
            if is_dir && self.expanded.contains(&path) {
                self.collect_rows(&path, depth + 1, out);
            }
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.flattened_rows();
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
        cx.notify();
    }

    fn activate_selected(&mut self, pin: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected_path.clone() else {
            return;
        };
        let rows = self.flattened_rows();
        let Some(row) = rows.into_iter().find(|r| r.entry.path == selected) else {
            return;
        };
        if row.entry.is_dir {
            self.toggle_dir(row.entry.path, cx);
        } else {
            (self.on_open_file)(row.entry.path, pin, window, cx);
        }
    }
}

impl Render for FilesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.flattened_rows();
        let theme = cx.theme();
        let header_label = if self.project_name.is_empty() {
            "← Terminals".to_string()
        } else {
            format!("← {} · Terminals", self.project_name)
        };
        let on_back = Rc::clone(&self.on_back_to_terminals);

        v_flex()
            .id("files-view")
            .test_support()
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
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
                        this.activate_selected(ev.keystroke.key == "enter", window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .gap(px(4.0))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .id("files-back-to-terminals")
                            .test_support()
                            .child(
                                Button::new("files-back-to-terminals-btn")
                                    .ghost()
                                    .xsmall()
                                    .label(header_label)
                                    .on_click(move |_, window, cx| on_back(window, cx)),
                            ),
                    )
                    .when(self.project_id.is_some(), |this| {
                        this.child(
                            h_flex()
                                .gap(px(2.0))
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
                                    Button::new("files-refresh")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Redo)
                                        .tooltip("Refresh")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh(cx);
                                        })),
                                )
                                .child(
                                    Button::new("files-reveal-project")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::FolderOpen)
                                        .tooltip("Reveal folder")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reveal_project(cx);
                                        })),
                                ),
                        )
                    }),
            )
            .when_some(self.new_file_input.clone(), |this, input| {
                this.child(
                    h_flex()
                        .w_full()
                        .px(px(8.0))
                        .py(px(6.0))
                        .gap(px(4.0))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .id("files-new-file-input")
                                .test_support()
                                .child(Input::new(&input).xsmall()),
                        )
                        .child(
                            Button::new("files-new-file-create")
                                .primary()
                                .xsmall()
                                .label("Add")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.commit_new_file(window, cx);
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
            .child(if self.project_id.is_none() {
                v_flex()
                    .flex_1()
                    .p(px(12.0))
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child("No Project selected"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Files shows the tree for the active Project. Open a Project terminal to browse or edit files."),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .id("files-tree-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(px(6.0))
                    .gap(px(2.0))
                    .children(rows.into_iter().enumerate().map(|(idx, row)| {
                        let path = row.entry.path.clone();
                        let name = row.entry.name.clone();
                        let is_dir = row.entry.is_dir;
                        let is_expanded = is_dir && self.expanded.contains(&path);
                        let is_selected = self.selected_path.as_deref() == Some(path.as_str());
                        let indent = px(8.0 + (row.depth as f32) * 14.0);
                        let path_for_click = path.clone();
                        let path_for_copy = path;
                        let on_open = Rc::clone(&self.on_open_file);

                        h_flex()
                            .id(("file-row", idx))
                            .w_full()
                            .pl(indent)
                            .pr(px(6.0))
                            .py(px(4.0))
                            .gap(px(6.0))
                            .items_center()
                            .justify_between()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .when(is_selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .on_click(cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                                this.selected_path = Some(path_for_click.clone());
                                if is_dir {
                                    this.toggle_dir(path_for_click.clone(), cx);
                                } else {
                                    let pin = ev.click_count() >= 2;
                                    on_open(path_for_click.clone(), pin, window, cx);
                                }
                                cx.notify();
                            }))
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.0))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(if is_dir {
                                                if is_expanded { "▾" } else { "▸" }
                                            } else {
                                                "·"
                                            }),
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
                                    Button::new(("file-copy", idx))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .tooltip("Copy path")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_entry_path(&path_for_copy, cx);
                                        })),
                                )
                            })
                    }))
                    .into_any_element()
            })
    }
}
