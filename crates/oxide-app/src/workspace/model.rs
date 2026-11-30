//! Single authoritative [`WorkspaceModel`] entity owning projects, terminal tabs,
//! active selection, panel visibility, split layouts, and session persistence.

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::{Context, Window};
use oxide_core::{ProjectSummary, TerminalPlace};

use super::session::{
    PersistedTerminalTab, PersistedTerminals, SessionSnapshot, read_session, write_session,
};
use super::split_layout::{Half, ProjectLayouts};
use crate::bridge::{CoreGlobal, run_core};
use crate::storage::{UiStorage, keys};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightTool {
    Issues,
    PullRequests,
}

impl RightTool {
    pub fn label(self) -> &'static str {
        match self {
            Self::Issues => "Issues",
            Self::PullRequests => "Pull request",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalTab {
    pub id: u32,
    pub project_id: Option<u32>,
    pub folder: Option<String>,
    pub repository: Option<String>,
    pub name: String,
    pub custom_name: bool,
    pub running: Option<String>,
}

/// Authoritative workspace state for one Oxide window.
pub struct WorkspaceModel {
    pub projects: Vec<ProjectSummary>,
    pub tabs: Vec<TerminalTab>,
    pub selected_tab_id: Option<u32>,
    pub next_tab_id: u32,
    pub folded_projects: BTreeSet<u32>,
    pub show_sidebar: bool,
    pub show_tools: bool,
    pub active_tool: RightTool,
    pub show_settings: bool,
    pub files_open: bool,
    pub sidebar_width: Option<f32>,
    pub tools_width: Option<f32>,
    pub layouts: ProjectLayouts,
    pub last_half: BTreeMap<u32, Half>,
    pub open_error: Option<String>,
}

impl WorkspaceModel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let restored = read_session(&storage);

        let (tabs, selected_tab_id, next_tab_id, last_half, folded_projects) =
            if let Some(snap) = restored {
                let tabs = snap
                    .terminals
                    .tabs
                    .into_iter()
                    .map(|t| TerminalTab {
                        id: t.id,
                        project_id: t.project_id,
                        folder: None,
                        repository: None,
                        name: t.name,
                        custom_name: t.custom_name,
                        running: None,
                    })
                    .collect();
                (
                    tabs,
                    snap.terminals.selected_id,
                    snap.terminals.next_id,
                    snap.last_half,
                    snap.folded.into_iter().collect(),
                )
            } else {
                let default_tab = TerminalTab {
                    id: 1,
                    project_id: None,
                    folder: None,
                    repository: None,
                    name: "Terminal 1".to_string(),
                    custom_name: false,
                    running: None,
                };
                (
                    vec![default_tab],
                    Some(1),
                    2,
                    BTreeMap::new(),
                    BTreeSet::new(),
                )
            };

        let sidebar_width = storage.read::<f32>(&keys::panel_size("sidebar"));
        let tools_width = storage.read::<f32>(&keys::panel_size("tools"));
        let layouts = storage
            .read::<ProjectLayouts>(keys::SPLIT_LAYOUTS)
            .unwrap_or_default();

        let model = Self {
            projects: Vec::new(),
            tabs,
            selected_tab_id,
            next_tab_id,
            folded_projects,
            show_sidebar: true,
            show_tools: false,
            active_tool: RightTool::Issues,
            show_settings: false,
            files_open: false,
            sidebar_width,
            tools_width,
            layouts,
            last_half,
            open_error: None,
        };

        model.load_projects(cx);
        model
    }

    pub fn selected_tab(&self) -> Option<&TerminalTab> {
        self.selected_tab_id
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
    }

    pub fn selected_project(&self) -> Option<&ProjectSummary> {
        let project_id = self.selected_tab()?.project_id?;
        self.projects
            .iter()
            .find(|p| p.id == project_id && !p.hidden)
    }

    pub fn load_projects(&self, cx: &mut Context<Self>) {
        run_core(
            cx,
            |core| core.list_projects(),
            |this, result, cx| match result {
                Ok(projects) => {
                    this.projects = projects;
                    this.open_error = None;
                    cx.notify();
                }
                Err(err) => {
                    this.open_error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();

        run_core(
            cx,
            |core| core.rescan_projects(),
            |this, result, cx| {
                if let Ok(projects) = result {
                    this.projects = projects;
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.show_sidebar = !self.show_sidebar;
        cx.notify();
    }

    pub fn toggle_tools(&mut self, cx: &mut Context<Self>) {
        self.show_tools = !self.show_tools;
        if self.show_tools {
            self.show_settings = false;
        }
        cx.notify();
    }

    pub fn select_tool(&mut self, tool: RightTool, cx: &mut Context<Self>) {
        self.active_tool = tool;
        self.show_tools = true;
        self.show_settings = false;
        cx.notify();
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.show_settings = !self.show_settings;
        cx.notify();
    }

    pub fn open_files_view(&mut self, cx: &mut Context<Self>) {
        self.show_sidebar = true;
        self.show_settings = false;
        self.files_open = true;
        cx.notify();
    }

    pub fn show_terminals_view(&mut self, cx: &mut Context<Self>) {
        self.files_open = false;
        cx.notify();
    }

    pub fn open_terminal(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        let id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        let tab = TerminalTab {
            id,
            project_id,
            folder: None,
            repository: None,
            name: format!("Terminal {id}"),
            custom_name: false,
            running: None,
        };
        self.tabs.push(tab);
        self.selected_tab_id = Some(id);
        self.show_settings = false;
        self.files_open = false;
        if let Some(pid) = project_id {
            self.folded_projects.remove(&pid);
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
    }

    pub fn select_terminal(&mut self, tab_id: u32, cx: &mut Context<Self>) {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return;
        }
        self.selected_tab_id = Some(tab_id);
        self.show_settings = false;
        self.files_open = false;
        if let Some(project_id) = self.selected_tab().and_then(|t| t.project_id) {
            self.folded_projects.remove(&project_id);
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
    }

    pub fn close_terminal(&mut self, tab_id: u32, cx: &mut Context<Self>) {
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        self.tabs.remove(pos);
        if self.selected_tab_id == Some(tab_id) {
            self.selected_tab_id = if self.tabs.is_empty() {
                None
            } else {
                let next_ix = pos.min(self.tabs.len() - 1);
                Some(self.tabs[next_ix].id)
            };
        }
        let storage = &CoreGlobal::read(cx).storage;
        storage.remove(&keys::terminal_session(&tab_id.to_string()));
        storage.remove(&keys::terminal_history(&tab_id.to_string()));
        self.persist_session(storage);
        cx.notify();
    }

    pub fn step_terminal(&mut self, direction: isize, cx: &mut Context<Self>) {
        if self.tabs.len() < 2 {
            return;
        }
        let Some(current_id) = self.selected_tab_id else {
            return;
        };
        let Some(ix) = self.tabs.iter().position(|t| t.id == current_id) else {
            return;
        };
        let len = self.tabs.len() as isize;
        let next = ((ix as isize + direction).rem_euclid(len)) as usize;
        let next_id = self.tabs[next].id;
        self.select_terminal(next_id, cx);
    }

    pub fn update_terminal_place(
        &mut self,
        tab_id: u32,
        place: TerminalPlace,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.folder = Some(place.folder);
            tab.project_id = place.project_id;
            tab.repository = place.repository;
            cx.notify();
        }
    }

    pub fn request_quit(&self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty_count = CoreGlobal::read(cx).core.dirty_editor_count();
        if dirty_count == 0 {
            cx.quit();
            return;
        }
        let label = if dirty_count == 1 {
            "1 file has unsaved changes.".to_string()
        } else {
            format!("{dirty_count} files have unsaved changes.")
        };
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::button::ButtonVariant;
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .title("Quit Oxide?")
                .description(label.clone())
                .confirm()
                .ok_text("Quit without saving")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(|_, _, cx| {
                    cx.quit();
                    true
                })
        });
    }

    pub fn open_external_link(&self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        match core.open_link(url) {
            Ok(()) => {}
            Err(oxide_core::Error::UnlistedLinkHost { host }) => {
                use gpui_kit::component::WindowExt as _;
                let url_for_ok = url.to_string();
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let core = Arc::clone(&core);
                    let url_inner = url_for_ok.clone();
                    alert
                        .title(format!("Open external link to {host}?"))
                        .description(url_for_ok.clone())
                        .confirm()
                        .ok_text("Open")
                        .on_ok(move |_, _, _| {
                            oxide_core::diag::best_effort(
                                "open confirmed link",
                                core.open_confirmed_link(&url_inner),
                            );
                            true
                        })
                });
            }
            Err(err) => {
                use gpui_kit::component::WindowExt as _;
                window.push_notification(err.to_string(), cx);
            }
        }
    }

    fn persist_session(&self, storage: &UiStorage) {
        let snapshot = SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: self
                    .tabs
                    .iter()
                    .map(|t| PersistedTerminalTab {
                        id: t.id,
                        project_id: t.project_id,
                        name: t.name.clone(),
                        custom_name: t.custom_name,
                    })
                    .collect(),
                selected_id: self.selected_tab_id,
                next_id: self.next_tab_id,
            },
            code: Vec::new(),
            last_half: self.last_half.clone(),
            folded: self.folded_projects.iter().copied().collect(),
        };
        write_session(storage, &snapshot);
    }
}

use std::sync::Arc;
