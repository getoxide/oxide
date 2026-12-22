//! New Terminal picker dialog (`Mod+N`) with Home, MRU Projects, and project creation flows.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Cancel, Confirm, DialogId};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Size, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, PathPromptOptions,
    Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use oxide_core::{GithubRepository, ProjectSummary, RemoteProject, SshHostTarget};

use super::picker_search::{
    PaletteActionId, PickerRow, PickerSshHost, initial_highlight_with_ssh, match_actions,
    move_highlight, picker_rows_with_remote,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::{CoreGlobal, run_core, run_core_in};
use oxide_ui::shortcuts::{PICKER_CLONE_GITHUB_CONTEXT, PickerGithubEnd, PickerGithubHome};
use oxide_ui::widgets::loading::{ButtonLoadingExt as _, MaterialSpinner};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerStep {
    Browse,
    NewProject,
    CloneUrl,
    CloneGithub,
}

type HomeCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type ProjectCallback = Rc<dyn Fn(ProjectSummary, &mut Window, &mut App)>;
type RemoteProjectCallback = Rc<dyn Fn(RemoteProject, &mut Window, &mut App)>;
type SshHostCallback = Rc<dyn Fn(SshHostTarget, &mut Window, &mut App)>;
type CancelCallback = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct PickerCallbacks {
    pub on_open_home: HomeCallback,
    pub on_open_project: ProjectCallback,
    pub on_open_ssh_host: SshHostCallback,
    pub on_cancel: CancelCallback,
}

/// Modal picker opened by New terminal (`Mod+N`).
pub struct NewTerminalPicker {
    projects: Vec<ProjectSummary>,
    remote_projects: Vec<RemoteProject>,
    remote_host_alias: Option<String>,
    remote_loading: bool,
    on_open_remote_project: Option<RemoteProjectCallback>,
    ssh_hosts: Vec<PickerSshHost>,
    /// The Project of the selected Terminal, highlighted while the filter is empty.
    current_project: Option<u32>,
    /// The SSH host connection key of the selected Terminal, highlighted while the filter is empty.
    current_ssh_key: Option<String>,
    callbacks: PickerCallbacks,
    step: PickerStep,
    highlight_ix: usize,
    scroll_handle: ScrollHandle,
    browse_row_focus: Vec<FocusHandle>,
    busy: bool,
    error: Option<String>,
    parent_dir: String,
    search_input: Entity<InputState>,
    name_input: Entity<InputState>,
    url_input: Entity<InputState>,
    github_query_input: Entity<InputState>,
    github_repos: Vec<GithubRepository>,
    github_highlight_ix: usize,
    github_scroll_handle: ScrollHandle,
    github_loading: bool,
    github_search_gen: u64,
    github_search_debounce: Option<Task<()>>,
    focus_handle: FocusHandle,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    activated: bool,
    _subscriptions: Vec<Subscription>,
}

fn close_dialog_slot(slot: &Cell<Option<DialogId>>, window: &mut Window, cx: &mut App) {
    if let Some(id) = slot.get() {
        window.close_dialog_by_id(id, cx);
    } else {
        window.close_dialog(cx);
    }
}

impl NewTerminalPicker {
    /// `current_project` or `current_ssh_key` is the context of the selected Terminal: its row starts highlighted.
    pub fn new(
        projects: Vec<ProjectSummary>,
        ssh_hosts: Vec<PickerSshHost>,
        current_project: Option<u32>,
        current_ssh_key: Option<String>,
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

        let default_parent = cx
            .try_global::<CoreGlobal>()
            .map(|g| g.core.user_home().to_string_lossy().to_string())
            .unwrap_or_else(|| {
                if cfg!(windows) {
                    std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
                } else {
                    std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
                }
                .unwrap_or_default()
            });

        let _subscriptions = vec![
            cx.subscribe_in(
                &search_input,
                window,
                |this, state, event, window, cx| match event {
                    InputEvent::Change => {
                        // An emptied filter shows the opening list again, highlighted as it opened.
                        this.highlight_ix = if state.read(cx).value().trim().is_empty() {
                            initial_highlight_with_ssh(
                                &picker_rows_with_remote(
                                    &this.projects,
                                    &this.remote_projects,
                                    &this.ssh_hosts,
                                    "",
                                ),
                                this.current_project,
                                this.current_ssh_key.as_deref(),
                            )
                        } else {
                            0
                        };
                        this.scroll_to_highlighted(cx);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        this.activate_highlighted(window, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&name_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_new_project(window, cx);
                }
            }),
            cx.subscribe_in(&url_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_clone_url(window, cx);
                }
            }),
            cx.subscribe_in(
                &github_query_input,
                window,
                |this, state, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.github_search_debounce = None;
                        if !this.github_repos.is_empty() && !this.busy {
                            this.clone_highlighted_github_repo(window, cx);
                        } else {
                            let query = state.read(cx).value().to_string();
                            this.search_github(query, cx);
                        }
                    }
                    InputEvent::Change => {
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

        let highlight_ix = initial_highlight_with_ssh(
            &picker_rows_with_remote(&projects, &[], &ssh_hosts, ""),
            current_project,
            current_ssh_key.as_deref(),
        );
        let scroll_handle = ScrollHandle::new();
        Self {
            projects,
            remote_projects: Vec::new(),
            remote_host_alias: None,
            remote_loading: false,
            on_open_remote_project: None,
            ssh_hosts,
            current_project,
            current_ssh_key,
            callbacks,
            step: PickerStep::Browse,
            highlight_ix,
            scroll_handle,
            browse_row_focus: Vec::new(),
            busy: false,
            error: None,
            parent_dir: default_parent,
            search_input,
            name_input,
            url_input,
            github_query_input,
            github_repos: Vec::new(),
            github_highlight_ix: 0,
            github_scroll_handle: ScrollHandle::new(),
            github_loading: false,
            github_search_gen: 0,
            github_search_debounce: None,
            focus_handle: cx.focus_handle(),
            dialog_id: Rc::new(Cell::new(None)),
            activated: false,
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

    fn close_self(&self, window: &mut Window, cx: &mut App) {
        close_dialog_slot(&self.dialog_id, window, cx);
    }

    fn cancel(&self, window: &mut Window, cx: &mut App) {
        self.close_self(window, cx);
        (self.callbacks.on_cancel)(window, cx);
    }

    pub fn set_remote_mode(
        &mut self,
        host_alias: String,
        loading: bool,
        on_open_remote_project: impl Fn(RemoteProject, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.remote_host_alias = Some(host_alias);
        self.remote_loading = loading;
        self.on_open_remote_project = Some(Rc::new(on_open_remote_project));
        cx.notify();
    }

    pub fn set_remote_projects(&mut self, projects: Vec<RemoteProject>, cx: &mut Context<Self>) {
        self.remote_projects = projects;
        self.remote_loading = false;
        if self.search_input.read(cx).value().trim().is_empty() && !self.remote_projects.is_empty()
        {
            // Highlight the first remote project right after Home for fast Enter selection.
            self.highlight_ix = 1;
        }
        cx.notify();
    }

    fn current_rows(&self, cx: &App) -> Vec<PickerRow> {
        let query = self.search_input.read(cx).value();
        picker_rows_with_remote(
            &self.projects,
            &self.remote_projects,
            &self.ssh_hosts,
            &query,
        )
    }

    fn activate_remote_project(
        &mut self,
        project: RemoteProject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activated {
            return;
        }
        if let Some(cb) = self.on_open_remote_project.clone() {
            self.activated = true;
            close_dialog_slot(&self.dialog_id, window, cx);
            cb(project, window, cx);
        }
    }

    fn scroll_to_highlighted(&self, cx: &App) {
        let rows_len = self.current_rows(cx).len();
        let child_ix = if self.highlight_ix >= rows_len {
            // Account for the separator element rendered between project rows and actions.
            self.highlight_ix + 1
        } else {
            self.highlight_ix
        };
        self.scroll_handle.scroll_to_item(child_ix);
    }

    fn activate_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activated {
            return;
        }
        self.activated = true;
        let cb = Rc::clone(&self.callbacks.on_open_home);
        self.close_self(window, cx);
        cb(window, cx);
    }

    fn activate_project(
        &mut self,
        project: ProjectSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activated {
            return;
        }
        self.activated = true;
        let cb = Rc::clone(&self.callbacks.on_open_project);
        self.close_self(window, cx);
        cb(project, window, cx);
    }

    fn activate_ssh_host(
        &mut self,
        target: SshHostTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activated {
            return;
        }
        self.activated = true;
        let cb = Rc::clone(&self.callbacks.on_open_ssh_host);
        self.close_self(window, cx);
        cb(target, window, cx);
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
                PickerRow::Home => self.activate_home(window, cx),
                PickerRow::RemoteProject(project) => {
                    self.activate_remote_project(project.clone(), window, cx)
                }
                PickerRow::Project(project) => self.activate_project(project.clone(), window, cx),
                PickerRow::SshHost(host) => self.activate_ssh_host(host.target.clone(), window, cx),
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
                let cb = Rc::clone(&this.callbacks.on_open_project);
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
                                this.error = Some(err.to_string());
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
        if parent.is_empty() || name.is_empty() {
            self.error = Some("Choose a parent folder and enter a project name.".to_string());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let cb = Rc::clone(&self.callbacks.on_open_project);
        let window_handle = window.window_handle();
        let dialog_id = Rc::clone(&self.dialog_id);
        run_core(
            cx,
            move |core| core.create_project(&parent, &name),
            move |this, result, cx| {
                eprintln!(
                    "clone_github_repo result: {:?}",
                    result.as_ref().map(|p| &p.name)
                );
                this.busy = false;
                match result {
                    Ok(project) => {
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            close_dialog_slot(&dialog_id, window, cx);
                            cb(project, window, cx);
                        });
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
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
        if parent.is_empty() || url.is_empty() {
            self.error = Some("Enter a Git URL and choose a parent folder.".to_string());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let cb = Rc::clone(&self.callbacks.on_open_project);
        let window_handle = window.window_handle();
        let dialog_id = Rc::clone(&self.dialog_id);
        run_core(
            cx,
            move |core| core.clone_project(&url, &parent),
            move |this, result, cx| {
                eprintln!(
                    "clone_github_repo result: {:?}",
                    result.as_ref().map(|p| &p.name)
                );
                this.busy = false;
                match result {
                    Ok(project) => {
                        let _updated = window_handle.update(cx, |_, window, cx| {
                            close_dialog_slot(&dialog_id, window, cx);
                            cb(project, window, cx);
                        });
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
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
                    Ok(repos) => {
                        this.github_repos = repos;
                        this.github_highlight_ix = 0;
                        this.scroll_to_github_highlighted();
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn scroll_to_github_highlighted(&self) {
        if self.github_repos.is_empty() {
            return;
        }
        let offset = usize::from(self.busy) + usize::from(self.github_loading);
        let ix = self.github_highlight_ix.min(self.github_repos.len() - 1);
        self.github_scroll_handle.scroll_to_item(offset + ix);
    }

    fn clone_highlighted_github_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.github_repos.is_empty() {
            return;
        }
        let ix = self.github_highlight_ix.min(self.github_repos.len() - 1);
        let full_name = self.github_repos[ix].name_with_owner.clone();
        self.clone_github_repo(full_name, window, cx);
    }

    fn clone_github_repo(
        &mut self,
        name_with_owner: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent = self.parent_dir.trim().to_string();
        if parent.is_empty() {
            self.error = Some("Choose a parent folder first.".to_string());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let cb = Rc::clone(&self.callbacks.on_open_project);
        let dialog_id = Rc::clone(&self.dialog_id);
        run_core_in(
            window,
            cx,
            move |core| core.clone_github_repository(&name_with_owner, &parent),
            move |this, result, window, cx| {
                this.busy = false;
                match result {
                    Ok(project) => {
                        close_dialog_slot(&dialog_id, window, cx);
                        cb(project, window, cx);
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                }
            },
        )
        .detach();
    }

    fn on_github_home(&mut self, _: &PickerGithubHome, _: &mut Window, cx: &mut Context<Self>) {
        if self.step == PickerStep::CloneGithub && !self.github_repos.is_empty() {
            self.github_highlight_ix = 0;
            self.scroll_to_github_highlighted();
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    fn on_github_end(&mut self, _: &PickerGithubEnd, _: &mut Window, cx: &mut Context<Self>) {
        if self.step == PickerStep::CloneGithub && !self.github_repos.is_empty() {
            self.github_highlight_ix = self.github_repos.len() - 1;
            self.scroll_to_github_highlighted();
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == PickerStep::CloneGithub {
            let count = self.github_repos.len();
            match event.keystroke.key.as_str() {
                "down" => {
                    self.github_highlight_ix = move_highlight(self.github_highlight_ix, count, 1);
                    self.scroll_to_github_highlighted();
                    cx.notify();
                    cx.stop_propagation();
                }
                "up" => {
                    self.github_highlight_ix = move_highlight(self.github_highlight_ix, count, -1);
                    self.scroll_to_github_highlighted();
                    cx.notify();
                    cx.stop_propagation();
                }
                "home" if count > 0 => {
                    self.github_highlight_ix = 0;
                    self.scroll_to_github_highlighted();
                    cx.notify();
                    cx.stop_propagation();
                }
                "end" if count > 0 => {
                    self.github_highlight_ix = count - 1;
                    self.scroll_to_github_highlighted();
                    cx.notify();
                    cx.stop_propagation();
                }
                "escape" => {
                    self.return_to_browse(window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }

        if self.step != PickerStep::Browse {
            if event.keystroke.key == "escape" {
                self.return_to_browse(window, cx);
                cx.stop_propagation();
            }
            return;
        }

        let focused_row_ix = self
            .browse_row_focus
            .iter()
            .position(|fh| fh.is_focused(window));
        let search_focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let total =
            self.current_rows(cx).len() + match_actions(&self.search_input.read(cx).value()).len();
        let current_ix = focused_row_ix.unwrap_or(self.highlight_ix);
        match event.keystroke.key.as_str() {
            "down" => {
                self.highlight_ix = move_highlight(current_ix, total, 1);
                self.scroll_to_highlighted(cx);
                if !search_focused && let Some(fh) = self.browse_row_focus.get(self.highlight_ix) {
                    fh.focus(window, cx);
                }
                cx.notify();
                cx.stop_propagation();
            }
            "up" => {
                self.highlight_ix = move_highlight(current_ix, total, -1);
                self.scroll_to_highlighted(cx);
                if !search_focused && let Some(fh) = self.browse_row_focus.get(self.highlight_ix) {
                    fh.focus(window, cx);
                }
                cx.notify();
                cx.stop_propagation();
            }
            "enter" | "space" if !search_focused => {
                if let Some(ix) = focused_row_ix {
                    self.highlight_ix = ix;
                    self.activate_highlighted(window, cx);
                    cx.stop_propagation();
                }
            }
            "escape" => {
                self.cancel(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn return_to_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = PickerStep::Browse;
        self.error = None;
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    fn on_cancel_action(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.step != PickerStep::Browse {
            self.return_to_browse(window, cx);
        } else {
            self.cancel(window, cx);
        }
    }

    fn on_confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == PickerStep::CloneGithub {
            if self
                .github_query_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            {
                return;
            }
            self.clone_highlighted_github_repo(window, cx);
            return;
        }
        if self.step != PickerStep::Browse {
            cx.propagate();
            return;
        }
        if self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            // `InputEvent::PressEnter` already activates the highlighted entry when the filter
            // input is focused; handling `Confirm` as well would open two terminals.
            return;
        }
        if let Some(ix) = self
            .browse_row_focus
            .iter()
            .position(|fh| fh.is_focused(window))
        {
            self.highlight_ix = ix;
        }
        self.activate_highlighted(window, cx);
    }
}

impl Render for NewTerminalPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search_input.read(cx).value();
        let rows = picker_rows_with_remote(
            &self.projects,
            &self.remote_projects,
            &self.ssh_hosts,
            &query,
        );
        let actions = match_actions(&query);
        let total = rows.len() + actions.len();

        let row_focus_handles: Vec<FocusHandle> = if self.step == PickerStep::Browse {
            let mut handles = Vec::with_capacity(total);
            for (row_ix, row) in rows.iter().enumerate() {
                let fh = match row {
                    PickerRow::Home => window
                        .use_keyed_state("picker-focus-home", cx, |_, cx| {
                            cx.focus_handle().tab_stop(true)
                        })
                        .read(cx)
                        .clone(),
                    PickerRow::RemoteProject(_) => window
                        .use_keyed_state(
                            ("picker-focus-remote-proj", row_ix as u64),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone(),
                    PickerRow::Project(p) => window
                        .use_keyed_state(("picker-focus-proj", p.id), cx, |_, cx| {
                            cx.focus_handle().tab_stop(true)
                        })
                        .read(cx)
                        .clone(),
                    PickerRow::SshHost(h) => window
                        .use_keyed_state(
                            (
                                "picker-focus-ssh",
                                super::sidebar_entries::ssh_host_key(&h.connection_key),
                            ),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone(),
                };
                handles.push(fh);
            }
            for action in &actions {
                let fh = window
                    .use_keyed_state(("picker-focus-action", action.id as usize), cx, |_, cx| {
                        cx.focus_handle().tab_stop(true)
                    })
                    .read(cx)
                    .clone();
                handles.push(fh);
            }
            handles
        } else {
            Vec::new()
        };
        self.browse_row_focus = row_focus_handles.clone();
        let focused_row_ix = row_focus_handles
            .iter()
            .position(|fh| fh.is_focused(window));

        let highlight = if let Some(ix) = focused_row_ix {
            ix
        } else if total == 0 {
            0
        } else {
            self.highlight_ix.min(total - 1)
        };

        v_flex()
            .id("new-terminal-picker")
            .test_support()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_github_home))
            .on_action(cx.listener(Self::on_github_end))
            .on_action(cx.listener(Self::on_confirm))
            .on_action(cx.listener(Self::on_cancel_action))
            .on_key_down(cx.listener(Self::on_key_down))
            .w_full()
            .gap_3()
            .when_some(self.error.as_ref(), |col, err| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(err.clone()),
                )
            })
            .child(match self.step {
                PickerStep::Browse => v_flex()
                    .gap_2()
                    .child(Input::new(&self.search_input).id("picker-search"))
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
                    .when(self.remote_loading, |col| {
                        let host = self.remote_host_alias.as_deref().unwrap_or("SSH host");
                        col.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    MaterialSpinner::new("picker-remote-spinner")
                                        .small()
                                        .color(cx.theme().muted_foreground),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("Scanning projects on {host}…")),
                                ),
                        )
                    })
                    .child(
                        v_flex()
                            .id("picker-browse-list")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .gap_1()
                            .children(rows.iter().enumerate().map(|(ix, row)| {
                                let selected = ix == highlight;
                                let row_focus = &row_focus_handles[ix];
                                let row_focused = row_focus.is_focused(window);
                                match row {
                                    PickerRow::Home => h_flex()
                                        .id("picker-row-home")
                                        .test_support()
                                        .track_focus(row_focus)
                                        .w_full()
                                        .px_2()
                                        .py_1()
                                        .rounded(cx.theme().radius)
                                        .border_1()
                                        .border_color(if row_focused {
                                            cx.theme().ring
                                        } else {
                                            cx.theme().transparent
                                        })
                                        .justify_between()
                                        .cursor_pointer()
                                        .when(selected, |el| el.bg(cx.theme().list_active))
                                        .when(!selected, |el| {
                                            el.hover(|s| s.bg(cx.theme().list_hover))
                                        })
                                        .active(|s| s.bg(cx.theme().list_active))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.activate_home(window, cx);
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
                                    PickerRow::RemoteProject(project) => {
                                        let palette = oxide_ui::theme::OxideTheme::read(cx).palette;
                                        let project_click = project.clone();
                                        let host_tag = self
                                            .remote_host_alias
                                            .clone()
                                            .unwrap_or_else(|| "SSH".to_owned());
                                        h_flex()
                                            .id(("picker-row-remote-project", ix as u64))
                                            .test_support()
                                            .track_focus(row_focus)
                                            .w_full()
                                            .px_2()
                                            .py_1()
                                            .rounded(cx.theme().radius)
                                            .border_1()
                                            .border_color(if row_focused {
                                                cx.theme().ring
                                            } else {
                                                cx.theme().transparent
                                            })
                                            .justify_between()
                                            .gap_2()
                                            .cursor_pointer()
                                            .when(selected, |el| el.bg(cx.theme().list_active))
                                            .when(!selected, |el| {
                                                el.hover(|s| s.bg(cx.theme().list_hover))
                                            })
                                            .active(|s| s.bg(cx.theme().list_active))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.activate_remote_project(
                                                    project_click.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .min_w_0()
                                                    .child(
                                                        Icon::new(LucideIcon::FolderGit2)
                                                            .small()
                                                            .text_color(palette.text_accent),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .truncate()
                                                            .child(project.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px(px(5.0))
                                                            .py(px(1.0))
                                                            .rounded(px(4.0))
                                                            .bg(palette.tint(palette.accent, 0.22))
                                                            .text_size(px(10.0))
                                                            .text_color(palette.text_accent)
                                                            .child(host_tag),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.text_muted)
                                                    .truncate()
                                                    .child(project.path.clone()),
                                            )
                                    }
                                    PickerRow::Project(project) => {
                                        let project_click = project.clone();
                                        h_flex()
                                            .id(("picker-row-project", project.id))
                                            .test_support()
                                            .track_focus(row_focus)
                                            .w_full()
                                            .px_2()
                                            .py_1()
                                            .rounded(cx.theme().radius)
                                            .border_1()
                                            .border_color(if row_focused {
                                                cx.theme().ring
                                            } else {
                                                cx.theme().transparent
                                            })
                                            .justify_between()
                                            .gap_2()
                                            .cursor_pointer()
                                            .when(selected, |el| el.bg(cx.theme().list_active))
                                            .when(!selected, |el| {
                                                el.hover(|s| s.bg(cx.theme().list_hover))
                                            })
                                            .active(|s| s.bg(cx.theme().list_active))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.activate_project(
                                                    project_click.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .min_w_0()
                                                    .child(
                                                        Icon::new(LucideIcon::FolderGit2)
                                                            .small()
                                                            .text_color(
                                                                cx.theme().muted_foreground,
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .truncate()
                                                            .child(project.name.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .truncate()
                                                    .child(project.path.clone()),
                                            )
                                    }
                                    PickerRow::SshHost(host) => {
                                        let target_click = host.target.clone();
                                        let host_key = super::sidebar_entries::ssh_host_key(
                                            &host.connection_key,
                                        );
                                        h_flex()
                                            .id(("picker-row-ssh", host_key))
                                            .test_support()
                                            .track_focus(row_focus)
                                            .w_full()
                                            .px_2()
                                            .py_1()
                                            .rounded(cx.theme().radius)
                                            .border_1()
                                            .border_color(if row_focused {
                                                cx.theme().ring
                                            } else {
                                                cx.theme().transparent
                                            })
                                            .justify_between()
                                            .gap_2()
                                            .cursor_pointer()
                                            .when(selected, |el| el.bg(cx.theme().list_active))
                                            .when(!selected, |el| {
                                                el.hover(|s| s.bg(cx.theme().list_hover))
                                            })
                                            .active(|s| s.bg(cx.theme().list_active))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.activate_ssh_host(
                                                    target_click.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .min_w_0()
                                                    .child(
                                                        Icon::new(LucideIcon::Server)
                                                            .small()
                                                            .text_color(if host.connected {
                                                                cx.theme().primary
                                                            } else {
                                                                cx.theme().muted_foreground
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .truncate()
                                                            .child(host.alias.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .truncate()
                                                    .child(host.detail.clone()),
                                            )
                                    }
                                }
                            }))
                            .when(!actions.is_empty(), |col| {
                                col.child(div().border_t_1().border_color(cx.theme().border).my_1())
                            })
                            .children(actions.iter().enumerate().map(|(ix, action)| {
                                let row_ix = rows.len() + ix;
                                let selected = row_ix == highlight;
                                let row_focus = &row_focus_handles[row_ix];
                                let row_focused = row_focus.is_focused(window);
                                let action_id = action.id;
                                h_flex()
                                    .id(("picker-action", ix))
                                    .test_support()
                                    .w_full()
                                    .px_2()
                                    .py_1()
                                    .rounded(cx.theme().radius)
                                    .border_1()
                                    .border_color(if !self.busy && row_focused {
                                        cx.theme().ring
                                    } else {
                                        cx.theme().transparent
                                    })
                                    .gap_2()
                                    .when(self.busy, |el| el.opacity(0.55))
                                    .when(!self.busy, |el| {
                                        el.track_focus(row_focus)
                                            .cursor_pointer()
                                            .when(selected, |el| el.bg(cx.theme().list_active))
                                            .when(!selected, |el| {
                                                el.hover(|s| s.bg(cx.theme().list_hover))
                                            })
                                            .active(|s| s.bg(cx.theme().list_active))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.trigger_action(action_id, window, cx);
                                            }))
                                    })
                                    .child(Icon::new(IconName::Plus).small())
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
                                        this.step = PickerStep::Browse;
                                        this.search_input
                                            .read(cx)
                                            .focus_handle(cx)
                                            .focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Input::new(&self.name_input).id("picker-new-project-name"))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .truncate()
                                    .child(format!("In: {}", self.parent_dir)),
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
                                            |this, path, _, cx| {
                                                this.parent_dir = path;
                                                cx.notify();
                                            },
                                        );
                                    })),
                            ),
                    )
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
                                        this.step = PickerStep::Browse;
                                        this.search_input
                                            .read(cx)
                                            .focus_handle(cx)
                                            .focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Input::new(&self.url_input).id("picker-clone-url"))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .truncate()
                                    .child(format!("Into: {}", self.parent_dir)),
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
                                            |this, path, _, cx| {
                                                this.parent_dir = path;
                                                cx.notify();
                                            },
                                        );
                                    })),
                            ),
                    )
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
                    .key_context(PICKER_CLONE_GITHUB_CONTEXT)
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
                                        this.step = PickerStep::Browse;
                                        this.search_input
                                            .read(cx)
                                            .focus_handle(cx)
                                            .focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Input::new(&self.github_query_input).id("picker-gh-search"))
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .truncate()
                                    .child(format!("Into: {}", self.parent_dir)),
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
                                            |this, path, _, cx| {
                                                this.parent_dir = path;
                                                cx.notify();
                                            },
                                        );
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("picker-gh-repo-list")
                            .test_support()
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .track_scroll(&self.github_scroll_handle)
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
                                let selected = !self.github_repos.is_empty()
                                    && ix
                                        == self
                                            .github_highlight_ix
                                            .min(self.github_repos.len() - 1);
                                h_flex()
                                    .id(("picker-gh-repo", ix))
                                    .test_support()
                                    .w_full()
                                    .px_2()
                                    .py_1()
                                    .rounded(cx.theme().radius)
                                    .justify_between()
                                    .when(self.busy, |el| el.opacity(0.55))
                                    .when(selected, |el| el.bg(cx.theme().list_active))
                                    .when(!self.busy, |el| {
                                        el.cursor_pointer()
                                            .when(!selected, |el| {
                                                el.hover(|s| s.bg(cx.theme().list_hover))
                                            })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[gpui_kit::test]
    fn activate_remote_project_fires_callback_only_once(cx: &mut gpui_kit::TestAppContext) {
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        cx.update(|cx| crate::init_app(&core, oxide_ui::storage::UiStorage::in_memory(), cx));

        let count = Rc::new(AtomicUsize::new(0));
        let count_cb = Rc::clone(&count);
        let task = cx.update(|cx| {
            gpui_kit::open_window(Default::default(), cx, |window, cx| {
                cx.new(|cx| {
                    let mut picker = NewTerminalPicker::new(
                        Vec::new(),
                        Vec::new(),
                        None,
                        None,
                        PickerCallbacks {
                            on_open_home: Rc::new(|_, _| {}),
                            on_open_project: Rc::new(|_, _, _| {}),
                            on_open_ssh_host: Rc::new(|_, _, _| {}),
                            on_cancel: Rc::new(|_, _| {}),
                        },
                        window,
                        cx,
                    );
                    picker.set_remote_mode(
                        "prod".to_string(),
                        false,
                        move |_, _, _| {
                            count_cb.fetch_add(1, Ordering::Relaxed);
                        },
                        cx,
                    );
                    picker.set_remote_projects(
                        vec![RemoteProject {
                            name: "app".to_string(),
                            path: "/home/dev/app".to_string(),
                        }],
                        cx,
                    );
                    picker
                })
            })
        });
        cx.run_until_parked();
        let mut task = std::pin::pin!(task);
        let std::task::Poll::Ready(opened) = Future::poll(
            task.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop()),
        ) else {
            panic!("open_window task did not finish");
        };
        let (handle, picker) = opened.expect("open window");

        cx.update_window(handle, |_, window, cx| {
            picker.update(cx, |p, cx| {
                p.activate_highlighted(window, cx);
                p.activate_highlighted(window, cx);
            });
        })
        .unwrap();
        assert_eq!(
            count.load(Ordering::Relaxed),
            1,
            "remote project callback must fire exactly once"
        );
    }
}
