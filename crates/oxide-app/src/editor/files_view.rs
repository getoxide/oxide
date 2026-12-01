//! Sidebar Files view: lazy directory tree, inline file creation, and reveal/copy actions.

use std::collections::{BTreeMap, BTreeSet};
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
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use oxide_core::FileEntry;

use crate::bridge::run_core;
use crate::shared::menu::context_menu_item;
use crate::theme::OxideTheme;

#[derive(Clone)]
struct FlattenedRow {
    entry: FileEntry,
    depth: usize,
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
                Icon::new(if self.is_dir {
                    IconName::Folder
                } else {
                    IconName::File
                })
                .xsmall()
                .text_color(theme.muted_foreground),
            )
            .child(self.label.clone())
    }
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
    cached_rows: Vec<FlattenedRow>,
    loading_dirs: BTreeSet<String>,
    selected_path: Option<String>,
    copied_path: Option<String>,
    _copy_reset_task: Option<Task<()>>,
    scroll_handle: UniformListScrollHandle,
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
            cached_rows: Vec::new(),
            loading_dirs: BTreeSet::new(),
            selected_path: None,
            copied_path: None,
            _copy_reset_task: None,
            scroll_handle: UniformListScrollHandle::new(),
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
        self.cached_rows.clear();
        self.loading_dirs.clear();
        self.selected_path = None;
        self.copied_path = None;
        self._copy_reset_task = None;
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
                        this.rebuild_flattened_rows();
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
        self.rebuild_flattened_rows();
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
            self.rebuild_flattened_rows();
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
        let window_handle = window.window_handle();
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
                        this.rebuild_flattened_rows();
                    }
                    this.load_dir(parent, cx);
                    this.error = None;
                    let rel_open = rel.clone();
                    let _updated = window_handle.update(cx, |_, window, cx| {
                        on_open_file(rel_open, true, window, cx);
                    });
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
        cx.notify();
    }

    fn activate_selected(&mut self, pin: bool, window: &mut Window, cx: &mut Context<Self>) {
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
            (self.on_open_file)(row.entry.path, pin, window, cx);
        }
    }
}

impl Render for FilesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row_count = self.cached_rows.len();
        let theme = cx.theme();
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
                        div()
                            .id("files-back-to-terminals")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Button::new("files-back-to-terminals-btn")
                                    .ghost()
                                    .xsmall()
                                    .w_full()
                                    .justify_start()
                                    .icon(IconName::ArrowLeft)
                                    .label(if self.project_name.is_empty() {
                                        "Terminals".to_string()
                                    } else {
                                        format!("{} · Terminals", self.project_name)
                                    })
                                    .on_click(move |_, window, cx| on_back(window, cx)),
                            ),
                    )
                    .when(self.project_id.is_some(), |this| {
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
                                    Button::new("files-refresh")
                                        .ghost()
                                        .xsmall()
                                        .loading(!self.loading_dirs.is_empty())
                                        .icon(IconName::RefreshCw)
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
                                        let path = row.entry.path.clone();
                                        let name = row.entry.name.clone();
                                        let is_dir = row.entry.is_dir;
                                        let is_expanded = is_dir && this.expanded.contains(&path);
                                        let is_selected =
                                            this.selected_path.as_deref() == Some(path.as_str());
                                        let is_copied =
                                            this.copied_path.as_deref() == Some(path.as_str());
                                        let indent = px(8.0 + (row.depth as f32) * 14.0);
                                        let full_path = this
                                            .root_path
                                            .as_ref()
                                            .map(|r| PathBuf::from(r).join(&path))
                                            .unwrap_or_else(|| PathBuf::from(&path));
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
                                        let on_open = Rc::clone(&this.on_open_file);
                                        let on_open_ctx = Rc::clone(&this.on_open_file);
                                        let entity_ctx = entity.clone();

                                        h_flex()
                                            .id(row_id)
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
                                                        on_open(
                                                            path_for_click.clone(),
                                                            pin,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                    cx.notify();
                                                },
                                            ))
                                            .context_menu(move |menu, _, _| {
                                                let p_open = path_for_ctx.clone();
                                                let p_copy = path_for_ctx.clone();
                                                let ent_toggle = entity_ctx.clone();
                                                let ent_copy = entity_ctx.clone();
                                                let ent_reveal = entity_ctx.clone();
                                                let open_cb = Rc::clone(&on_open_ctx);
                                                menu.item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-open-{p_open}"
                                                    )),
                                                    if is_dir {
                                                        if is_expanded {
                                                            "Collapse"
                                                        } else {
                                                            "Expand"
                                                        }
                                                    } else {
                                                        "Open in Code"
                                                    },
                                                    None,
                                                    true,
                                                    move |_, window, cx| {
                                                        if is_dir {
                                                            ent_toggle.update(cx, |this, cx| {
                                                                this.toggle_dir(
                                                                    p_open.clone(),
                                                                    cx,
                                                                );
                                                            });
                                                        } else {
                                                            open_cb(
                                                                p_open.clone(),
                                                                true,
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    },
                                                ))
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
                                                .separator()
                                                .item(context_menu_item(
                                                    SharedString::from(format!(
                                                        "ctx-file-reveal-{path_for_ctx}"
                                                    )),
                                                    "Reveal folder",
                                                    Some(IconName::ExternalLink),
                                                    true,
                                                    move |_, _, cx| {
                                                        ent_reveal.update(cx, |this, cx| {
                                                            this.reveal_project(cx);
                                                        });
                                                    },
                                                ))
                                            })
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
                                                        Icon::new(if is_dir {
                                                            if is_expanded {
                                                                IconName::FolderOpen
                                                            } else {
                                                                IconName::Folder
                                                            }
                                                        } else {
                                                            IconName::File
                                                        })
                                                        .small()
                                                        .text_color(theme.muted_foreground),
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
