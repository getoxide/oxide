//! New Terminal picker dialog (⌘N on macOS, Ctrl+Shift+N elsewhere) with Home, MRU Projects, and project creation flows.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Cancel, Confirm, DialogId};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size, StyledExt as _, WindowExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, PathPromptOptions,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    Window, div, prelude::FluentBuilder as _, px,
};
use oxide_core::{GithubRepository, ProjectSummary};

use super::picker_search::{
    PaletteActionId, PickerRow, PickerSectionId, match_actions, move_highlight, picker_rows,
    picker_sections,
};
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, run_core};
use crate::shared::loading::{ButtonLoadingExt as _, MaterialSpinner};
use crate::terminal::sidebar_entries::readable_path;

/// The field a picker error is about: it is shown under that field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerField {
    /// The list of places, for errors of Add local folder.
    Places,
    /// The new Project's name.
    Name,
    /// The Git URL to clone.
    Url,
    /// The parent folder a Project is created or cloned in.
    Parent,
    /// The GitHub repository search and its results.
    Github,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldError {
    field: PickerField,
    message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerStep {
    Browse,
    NewProject,
    CloneUrl,
    CloneGithub,
}

type HomeCallback = Arc<dyn Fn(&mut Window, &mut App)>;
type ProjectCallback = Arc<dyn Fn(ProjectSummary, &mut Window, &mut App)>;
type CancelCallback = Arc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct PickerCallbacks {
    pub on_open_home: HomeCallback,
    pub on_open_project: ProjectCallback,
    pub on_cancel: CancelCallback,
}

/// Modal picker opened by New terminal (⌘N on macOS, Ctrl+Shift+N elsewhere).
pub struct NewTerminalPicker {
    projects: Vec<ProjectSummary>,
    /// The Project of the selected Terminal, highlighted while the filter is empty.
    current_project: Option<u32>,
    callbacks: PickerCallbacks,
    step: PickerStep,
    highlight_ix: usize,
    busy: bool,
    error: Option<FieldError>,
    parent_dir: String,
    search_input: Entity<InputState>,
    name_input: Entity<InputState>,
    url_input: Entity<InputState>,
    github_query_input: Entity<InputState>,
    github_repos: Vec<GithubRepository>,
    github_loading: bool,
    github_search_gen: u64,
    github_search_debounce: Option<Task<()>>,
    focus_handle: FocusHandle,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _subscriptions: Vec<Subscription>,
}

fn action_element_id(id: PaletteActionId) -> &'static str {
    match id {
        PaletteActionId::AddFolder => "picker-action-add-folder",
        PaletteActionId::NewProject => "picker-action-new-project",
        PaletteActionId::CloneUrl => "picker-action-clone-url",
        PaletteActionId::CloneGithub => "picker-action-clone-github",
    }
}

fn close_dialog_slot(slot: &Cell<Option<DialogId>>, window: &mut Window, cx: &mut App) {
    if let Some(id) = slot.get() {
        window.close_dialog_by_id(id, cx);
    } else {
        window.close_dialog(cx);
    }
}

impl NewTerminalPicker {
    /// `current_project` is the Project of the selected Terminal: its row starts highlighted.
    pub fn new(
        projects: Vec<ProjectSummary>,
        current_project: Option<u32>,
        callbacks: PickerCallbacks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter projects or actions…"));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("my-project"));
        let url_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("https://github.com/owner/repo.git"));
        let github_query_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search your GitHub repositories…"));

        let default_parent = if cfg!(windows) {
            std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
        } else {
            std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
        }
        .unwrap_or_default();

        let _subscriptions = vec![
            cx.subscribe_in(
                &search_input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        // The first row is the best one: the current Project, else Home, else
                        // the best match.
                        this.highlight_ix = 0;
                        this.clear_error(PickerField::Places);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        this.activate_highlighted(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &name_input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.submit_new_project(window, cx),
                    InputEvent::Change => {
                        this.clear_error(PickerField::Name);
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &url_input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.submit_clone_url(window, cx),
                    InputEvent::Change => {
                        this.clear_error(PickerField::Url);
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &github_query_input,
                window,
                |this, state, event, _, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.github_search_debounce = None;
                        let query = state.read(cx).value().to_string();
                        this.search_github(query, cx);
                    }
                    InputEvent::Change => {
                        this.clear_error(PickerField::Github);
                        let query = state.read(cx).value().to_string();
                        this.github_search_debounce = Some(cx.spawn(async move |weak, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(250))
                                .await;
                            let _updated = weak.update(cx, |this, cx| {
                                this.github_search_debounce = None;
                                this.search_github(query, cx);
                            });
                        }));
                    }
                    _ => {}
                },
            ),
        ];

        Self {
            projects,
            current_project,
            callbacks,
            step: PickerStep::Browse,
            highlight_ix: 0,
            busy: false,
            error: None,
            parent_dir: default_parent,
            search_input,
            name_input,
            url_input,
            github_query_input,
            github_repos: Vec::new(),
            github_loading: false,
            github_search_gen: 0,
            github_search_debounce: None,
            focus_handle: cx.focus_handle(),
            dialog_id: Rc::new(Cell::new(None)),
            _subscriptions,
        }
    }

    pub fn set_dialog_id(&self, id: DialogId) {
        self.dialog_id.set(Some(id));
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    fn set_error(&mut self, field: PickerField, message: impl Into<String>) {
        self.error = Some(FieldError {
            field,
            message: message.into(),
        });
    }

    /// Clears the error shown under `field`, once the user changes that field.
    fn clear_error(&mut self, field: PickerField) {
        if self
            .error
            .as_ref()
            .is_some_and(|error| error.field == field)
        {
            self.error = None;
        }
    }

    /// The error under `field`, if it has one.
    fn render_field_error(
        &self,
        field: PickerField,
        id: &'static str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let error = self.error.as_ref().filter(|error| error.field == field)?;
        Some(
            div()
                .id(id)
                .test_support()
                .text_xs()
                .text_color(cx.theme().danger)
                .child(error.message.clone())
                .into_any_element(),
        )
    }

    /// Sets the parent folder a Project is created or cloned in.
    fn set_parent_dir(&mut self, path: String, cx: &mut Context<Self>) {
        self.parent_dir = path;
        self.clear_error(PickerField::Parent);
        cx.notify();
    }

    /// Leaves a form for the list of places, keeping what the user typed in it.
    fn back_to_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = PickerStep::Browse;
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    fn close_self(&self, window: &mut Window, cx: &mut App) {
        close_dialog_slot(&self.dialog_id, window, cx);
    }

    fn cancel(&self, window: &mut Window, cx: &mut App) {
        self.close_self(window, cx);
        (self.callbacks.on_cancel)(window, cx);
    }

    fn current_rows(&self, cx: &App) -> Vec<PickerRow> {
        let query = self.search_input.read(cx).value();
        picker_rows(&self.projects, &query, self.current_project)
    }

    fn activate_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.current_rows(cx);
        let actions = match_actions(&self.search_input.read(cx).value());
        let total = rows.len() + actions.len();
        if total == 0 {
            return;
        }
        let ix = self.highlight_ix.min(total - 1);
        if ix < rows.len() {
            match &rows[ix] {
                PickerRow::Home => {
                    let cb = Arc::clone(&self.callbacks.on_open_home);
                    self.close_self(window, cx);
                    cb(window, cx);
                }
                PickerRow::Project(project) => {
                    let project = project.clone();
                    let cb = Arc::clone(&self.callbacks.on_open_project);
                    self.close_self(window, cx);
                    cb(project, window, cx);
                }
            }
        } else {
            let action = actions[ix - rows.len()];
            self.trigger_action(action.id, window, cx);
        }
    }

    fn trigger_action(&mut self, id: PaletteActionId, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        match id {
            PaletteActionId::AddFolder => self.pick_and_add_folder(window, cx),
            PaletteActionId::NewProject => {
                self.step = PickerStep::NewProject;
                self.name_input.read(cx).focus_handle(cx).focus(window, cx);
                cx.notify();
            }
            PaletteActionId::CloneUrl => {
                self.step = PickerStep::CloneUrl;
                self.url_input.read(cx).focus_handle(cx).focus(window, cx);
                cx.notify();
            }
            PaletteActionId::CloneGithub => {
                self.step = PickerStep::CloneGithub;
                self.github_query_input
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
                self.search_github(String::new(), cx);
                cx.notify();
            }
        }
    }

    fn pick_folder_into(
        &mut self,
        prompt: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_picked: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path_str = path.to_string_lossy().to_string();
            let _updated = this.update_in(cx, |this, window, cx| {
                on_picked(this, path_str, window, cx);
            });
        })
        .detach();
    }

    fn pick_and_add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder_into(
            "Add folder as Project",
            window,
            cx,
            |this, path, window, cx| {
                this.busy = true;
                cx.notify();
                let cb = Arc::clone(&this.callbacks.on_open_project);
                let window_handle = window.window_handle();
                let dialog_id = Rc::clone(&this.dialog_id);
                run_core(
                    cx,
                    move |core| core.add_project(&path),
                    move |this, result, cx| {
                        this.busy = false;
                        match result {
                            Ok(project) => {
                                let _updated = window_handle.update(cx, |_, window, cx| {
                                    close_dialog_slot(&dialog_id, window, cx);
                                    cb(project, window, cx);
                                });
                            }
                            Err(err) => {
                                this.set_error(PickerField::Places, err.to_string());
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            },
        );
    }

    fn submit_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.parent_dir.trim().to_string();
        let name = self.name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.set_error(PickerField::Name, "Enter a name for the new Project.");
            cx.notify();
            return;
        }
        if parent.is_empty() {
            self.set_error(
                PickerField::Parent,
                "Choose the folder to create the Project in.",
            );
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let cb = Arc::clone(&self.callbacks.on_open_project);
        let window_handle = window.window_handle();
        let dialog_id = Rc::clone(&self.dialog_id);
        run_core(
            cx,
            move |core| core.create_project(&parent, &name),
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(project) => {
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            close_dialog_slot(&dialog_id, window, cx);
                            cb(project, window, cx);
                        });
                    }
                    Err(err) => {
                        this.set_error(PickerField::Name, err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }

    fn submit_clone_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.parent_dir.trim().to_string();
        let url = self.url_input.read(cx).value().trim().to_string();
        if url.is_empty() {
            self.set_error(
                PickerField::Url,
                "Enter a Git URL, such as https://github.com/owner/repo.git.",
            );
            cx.notify();
            return;
        }
        if parent.is_empty() {
            self.set_error(PickerField::Parent, "Choose the folder to clone into.");
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let cb = Arc::clone(&self.callbacks.on_open_project);
        let window_handle = window.window_handle();
        let dialog_id = Rc::clone(&self.dialog_id);
        run_core(
            cx,
            move |core| core.clone_project(&url, &parent),
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(project) => {
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            close_dialog_slot(&dialog_id, window, cx);
                            cb(project, window, cx);
                        });
                    }
                    Err(err) => {
                        this.set_error(PickerField::Url, err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }

    fn search_github(&mut self, query: String, cx: &mut Context<Self>) {
        self.github_search_gen = self.github_search_gen.wrapping_add(1);
        let search_gen = self.github_search_gen;
        self.github_loading = true;
        cx.notify();
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let result = cx
                .background_executor()
                .spawn(async move { core.search_github_repositories(&query) })
                .await;
            let _updated = this.update(cx, |this, cx| {
                if this.github_search_gen != search_gen {
                    return;
                }
                this.github_loading = false;
                match result {
                    Ok(repos) => this.github_repos = repos,
                    Err(err) => this.set_error(PickerField::Github, err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn clone_github_repo(
        &mut self,
        name_with_owner: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent = self.parent_dir.trim().to_string();
        if parent.is_empty() {
            self.set_error(PickerField::Parent, "Choose the folder to clone into.");
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let cb = Arc::clone(&self.callbacks.on_open_project);
        let window_handle = window.window_handle();
        let dialog_id = Rc::clone(&self.dialog_id);
        run_core(
            cx,
            move |core| core.clone_github_repository(&name_with_owner, &parent),
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(project) => {
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            close_dialog_slot(&dialog_id, window, cx);
                            cb(project, window, cx);
                        });
                    }
                    Err(err) => {
                        this.set_error(PickerField::Github, err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }

    /// One place in the list: its name as the main text and, for a Project, its short
    /// home-relative path as the secondary text.
    fn render_place_row(
        &self,
        row: &PickerRow,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match row {
            PickerRow::Home => h_flex()
                .id("picker-row-home")
                .test_support()
                .w_full()
                .px_2()
                .py_1()
                .rounded(cx.theme().radius)
                .justify_between()
                .cursor_pointer()
                .when(selected, |el| el.bg(cx.theme().list_active))
                .when(!selected, |el| el.hover(|s| s.bg(cx.theme().list_hover)))
                .active(|s| s.bg(cx.theme().list_active))
                .on_click(cx.listener(|this, _, window, cx| {
                    let cb = Arc::clone(&this.callbacks.on_open_home);
                    this.close_self(window, cx);
                    cb(window, cx);
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::House)
                                .small()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(div().text_sm().child("Home")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("~"),
                ),
            PickerRow::Project(project) => {
                let project_click = project.clone();
                h_flex()
                    .id(("picker-row-project", project.id))
                    .test_support()
                    .w_full()
                    .px_2()
                    .py_1()
                    .rounded(cx.theme().radius)
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(cx.theme().list_active))
                    .when(!selected, |el| el.hover(|s| s.bg(cx.theme().list_hover)))
                    .active(|s| s.bg(cx.theme().list_active))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let cb = Arc::clone(&this.callbacks.on_open_project);
                        this.close_self(window, cx);
                        cb(project_click.clone(), window, cx);
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .min_w_0()
                            .child(
                                Icon::new(LucideIcon::FolderGit2)
                                    .small()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(div().text_sm().truncate().child(project.name.clone())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .truncate()
                            .child(readable_path(&project.path)),
                    )
            }
        }
        .into_any_element()
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.step != PickerStep::Browse {
            if event.keystroke.key == "escape" {
                self.back_to_browse(window, cx);
                cx.stop_propagation();
            }
            return;
        }

        let total =
            self.current_rows(cx).len() + match_actions(&self.search_input.read(cx).value()).len();
        match event.keystroke.key.as_str() {
            "down" => {
                self.highlight_ix = move_highlight(self.highlight_ix, total, 1);
                cx.notify();
                cx.stop_propagation();
            }
            "up" => {
                self.highlight_ix = move_highlight(self.highlight_ix, total, -1);
                cx.notify();
                cx.stop_propagation();
            }
            "escape" => {
                self.cancel(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Render for NewTerminalPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search_input.read(cx).value();
        let sections = picker_sections(&self.projects, &query, self.current_project);
        let rows_len: usize = sections.iter().map(|section| section.rows.len()).sum();
        let actions = match_actions(&query);
        let total = rows_len + actions.len();
        let highlight = if total == 0 {
            0
        } else {
            self.highlight_ix.min(total - 1)
        };
        let mut place_items: Vec<AnyElement> = Vec::with_capacity(rows_len + sections.len());
        let mut row_ix = 0;
        for section in &sections {
            if let Some(title) = section.id.title() {
                place_items.push(
                    div()
                        .id(match section.id {
                            PickerSectionId::Current => "picker-section-current",
                            PickerSectionId::Other => "picker-section-other",
                            PickerSectionId::All => "picker-section-all",
                        })
                        .test_support()
                        .px_2()
                        .when(row_ix > 0, |el| el.pt_2())
                        .text_xs()
                        .font_medium()
                        .text_color(cx.theme().muted_foreground)
                        .child(title)
                        .into_any_element(),
                );
            }
            for row in &section.rows {
                place_items.push(self.render_place_row(row, row_ix == highlight, cx));
                row_ix += 1;
            }
        }

        v_flex()
            .id("new-terminal-picker")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            // Enter belongs to the picker: its fields act on it (open a place, run an action,
            // submit a form), so the dialog must not also take it as a confirmation and close.
            .on_action(cx.listener(|_, _: &Confirm, _, _| {}))
            // Esc in a form goes back to the list; on the list it closes the picker.
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                if this.step == PickerStep::Browse {
                    cx.propagate();
                } else {
                    this.back_to_browse(window, cx);
                }
            }))
            .w_full()
            .gap_3()
            .child(match self.step {
                PickerStep::Browse => v_flex()
                    .gap_2()
                    .child(Input::new(&self.search_input).id("picker-search"))
                    .children(self.render_field_error(
                        PickerField::Places,
                        "picker-places-error",
                        cx,
                    ))
                    .when(self.busy, |col| {
                        col.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    MaterialSpinner::new("picker-adding-spinner")
                                        .small()
                                        .color(cx.theme().muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("Adding project…"),
                                ),
                        )
                    })
                    .child(
                        v_flex()
                            .max_h(px(320.))
                            .overflow_y_scrollbar()
                            .gap_1()
                            .children(place_items)
                            .when(!actions.is_empty(), |col| {
                                col.child(div().border_t_1().border_color(cx.theme().border).my_1())
                            })
                            .children(actions.iter().enumerate().map(|(ix, action)| {
                                let selected = rows_len + ix == highlight;
                                let action_id = action.id;
                                h_flex()
                                    .id(action_element_id(action_id))
                                    .test_support()
                                    .w_full()
                                    .px_2()
                                    .py_1()
                                    .rounded(cx.theme().radius)
                                    .gap_2()
                                    .when(self.busy, |el| el.opacity(0.55))
                                    .when(!self.busy, |el| {
                                        el.cursor_pointer()
                                            .when(selected, |el| el.bg(cx.theme().list_active))
                                            .when(!selected, |el| {
                                                el.hover(|s| s.bg(cx.theme().list_hover))
                                            })
                                            .active(|s| s.bg(cx.theme().list_active))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.trigger_action(action_id, window, cx);
                                            }))
                                    })
                                    .child(
                                        Icon::new(action.icon)
                                            .small()
                                            .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(div().text_sm().child(action.label))
                            })),
                    )
                    .into_any_element(),
                PickerStep::NewProject => v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .child("Create a new Project"),
                            )
                            .child(
                                Button::new("picker-back")
                                    .ghost()
                                    .xsmall()
                                    .label("Back")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.back_to_browse(window, cx);
                                    })),
                            ),
                    )
                    .child(Input::new(&self.name_input).id("picker-new-project-name"))
                    .children(self.render_field_error(
                        PickerField::Name,
                        "picker-new-project-name-error",
                        cx,
                    ))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .truncate()
                                    .child(format!("In: {}", readable_path(&self.parent_dir))),
                            )
                            .child(
                                Button::new("picker-choose-parent")
                                    .small()
                                    .label("Choose folder…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_folder_into(
                                            "Choose parent folder",
                                            window,
                                            cx,
                                            |this, path, _, cx| this.set_parent_dir(path, cx),
                                        );
                                    })),
                            ),
                    )
                    .children(self.render_field_error(
                        PickerField::Parent,
                        "picker-new-project-parent-error",
                        cx,
                    ))
                    .child(
                        h_flex().justify_end().child(
                            Button::new("picker-create-submit")
                                .primary()
                                .small()
                                .material_loading(
                                    "picker-create-submit-spinner",
                                    self.busy,
                                    None,
                                    "Create",
                                    Size::Small,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_new_project(window, cx);
                                })),
                        ),
                    )
                    .into_any_element(),
                PickerStep::CloneUrl => v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(div().text_sm().font_semibold().child("Clone from Git URL"))
                            .child(
                                Button::new("picker-back-clone")
                                    .ghost()
                                    .xsmall()
                                    .label("Back")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.back_to_browse(window, cx);
                                    })),
                            ),
                    )
                    .child(Input::new(&self.url_input).id("picker-clone-url"))
                    .children(self.render_field_error(
                        PickerField::Url,
                        "picker-clone-url-error",
                        cx,
                    ))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .truncate()
                                    .child(format!("Into: {}", readable_path(&self.parent_dir))),
                            )
                            .child(
                                Button::new("picker-clone-parent")
                                    .small()
                                    .label("Choose folder…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_folder_into(
                                            "Choose parent folder",
                                            window,
                                            cx,
                                            |this, path, _, cx| this.set_parent_dir(path, cx),
                                        );
                                    })),
                            ),
                    )
                    .children(self.render_field_error(
                        PickerField::Parent,
                        "picker-clone-parent-error",
                        cx,
                    ))
                    .child(
                        h_flex().justify_end().child(
                            Button::new("picker-clone-submit")
                                .primary()
                                .small()
                                .material_loading(
                                    "picker-clone-submit-spinner",
                                    self.busy,
                                    None,
                                    "Clone",
                                    Size::Small,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_clone_url(window, cx);
                                })),
                        ),
                    )
                    .into_any_element(),
                PickerStep::CloneGithub => v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .child("Clone a GitHub repository"),
                            )
                            .child(
                                Button::new("picker-back-gh")
                                    .ghost()
                                    .xsmall()
                                    .label("Back")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.back_to_browse(window, cx);
                                    })),
                            ),
                    )
                    .child(Input::new(&self.github_query_input).id("picker-gh-search"))
                    .children(self.render_field_error(PickerField::Github, "picker-gh-error", cx))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .truncate()
                                    .child(format!("Into: {}", readable_path(&self.parent_dir))),
                            )
                            .child(
                                Button::new("picker-gh-parent")
                                    .small()
                                    .label("Choose folder…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_folder_into(
                                            "Choose parent folder",
                                            window,
                                            cx,
                                            |this, path, _, cx| this.set_parent_dir(path, cx),
                                        );
                                    })),
                            ),
                    )
                    .children(self.render_field_error(
                        PickerField::Parent,
                        "picker-gh-parent-error",
                        cx,
                    ))
                    .child(
                        v_flex()
                            .max_h(px(220.))
                            .overflow_y_scrollbar()
                            .gap_1()
                            .when(self.busy, |col| {
                                col.child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            MaterialSpinner::new("picker-cloning-spinner")
                                                .small()
                                                .color(cx.theme().muted_foreground),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("Cloning repository…"),
                                        ),
                                )
                            })
                            .when(self.github_loading, |col| {
                                col.child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            MaterialSpinner::new("picker-github-spinner")
                                                .small()
                                                .color(cx.theme().muted_foreground),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("Searching GitHub…"),
                                        ),
                                )
                            })
                            .children(self.github_repos.iter().enumerate().map(|(ix, repo)| {
                                let full_name = repo.name_with_owner.clone();
                                h_flex()
                                    .id(("picker-gh-repo", ix))
                                    .w_full()
                                    .px_2()
                                    .py_1()
                                    .rounded(cx.theme().radius)
                                    .justify_between()
                                    .when(self.busy, |el| el.opacity(0.55))
                                    .when(!self.busy, |el| {
                                        el.cursor_pointer()
                                            .hover(|s| s.bg(cx.theme().list_hover))
                                            .active(|s| s.bg(cx.theme().list_active))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.clone_github_repo(
                                                    full_name.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                    })
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                Icon::new(LucideIcon::BookMarked)
                                                    .small()
                                                    .text_color(cx.theme().muted_foreground),
                                            )
                                            .child(
                                                div().text_sm().child(repo.name_with_owner.clone()),
                                            ),
                                    )
                                    .when(repo.is_private, |row| {
                                        row.child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("Private"),
                                        )
                                    })
                            })),
                    )
                    .into_any_element(),
            })
    }
}
