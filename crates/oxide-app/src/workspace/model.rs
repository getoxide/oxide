//! Single authoritative [`WorkspaceModel`] entity owning projects, terminal tabs,
//! active selection, panel visibility, split layouts, and session persistence.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, IconName, WindowExt as _, h_flex};
use gpui_kit::{
    App, AsyncApp, AsyncWindowContext, Context, EventEmitter, InteractiveElement as _,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    TestSupportExt as _, Window, div, px,
};
use oxide_core::{GithubTarget, ProjectSummary, TerminalPlace};

use super::panel_layout::{LayoutPriority, WorkspaceLayout, workspace_layout};
use super::session::{
    PersistedSshHost, PersistedTerminalTab, PersistedTerminals, SessionSnapshot, read_session,
    write_session,
};
use super::split_layout::{CodeTarget, Half, ProjectLayout, ProjectLayouts};
use oxide_github_ui::github_cache::GithubProjectCache;
use oxide_terminal_ui::saved_session::read_terminal_cwd;
use oxide_terminal_ui::session_view::PullRequestSighting;
use oxide_terminal_ui::sidebar_entries::{
    SidebarTopKey, reorder_project_terminal, reorder_ssh_terminal, reorder_top_level_entry,
    sidebar_entries, sidebar_order,
};
use oxide_terminal_ui::status::TerminalStatus;
use oxide_terminal_ui::tab::{RunningProgram, SshConnectionState, TerminalTab};
use oxide_ui::bridge::{CoreGlobal, run_core};
use oxide_ui::preferences::{self, MAX_FILES_FRACTION, MIN_FILES_FRACTION};
use oxide_ui::storage::{UiStorage, keys};
use oxide_ui::theme::OxideTheme;
use oxide_ui::updates;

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

/// A Terminal's dock was opened on a pull request it showed.
pub struct PullRequestOpened {
    pub terminal_id: u32,
    pub project_id: u32,
    pub number: u32,
}

impl EventEmitter<PullRequestOpened> for WorkspaceModel {}

/// What a Terminal's right dock shows.
#[derive(Debug, Clone, Copy)]
struct Dock {
    open: bool,
    tool: RightTool,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            open: false,
            tool: RightTool::Issues,
        }
    }
}

/// A link a Terminal showed, waiting for GitHub to say whether it is a new pull request.
struct LinkCheck {
    tab_id: u32,
    project_id: u32,
    url: String,
    since: SystemTime,
}

/// The most links waiting at once; older ones are dropped.
const MAX_QUEUED_LINK_CHECKS: usize = 16;

/// The sidebar opens split in half between the Terminals and the Files view.
pub const DEFAULT_FILES_FRACTION: f32 = 0.5;

/// Authoritative workspace state for one Oxide window.
pub struct WorkspaceModel {
    pub projects: Vec<ProjectSummary>,
    pub tabs: Vec<TerminalTab>,
    pub selected_tab_id: Option<u32>,
    pub next_tab_id: u32,
    pub folded_projects: BTreeSet<u32>,
    pub folded_ssh_hosts: BTreeSet<String>,
    pub ssh_states: BTreeMap<String, SshConnectionState>,
    pub ssh_transport_modes: BTreeMap<String, oxide_core::SshTransportMode>,
    pub show_sidebar: bool,
    /// Temporarily suppress both panels without overwriting the user's layout.
    focus_mode: bool,
    panel_priority: LayoutPriority,
    /// Each Terminal's own right dock, by tab id; one never touched is closed, on Issues.
    docks: BTreeMap<Option<u32>, Dock>,
    /// Links already taken by a Terminal: a pull request opens by itself only once.
    shown_pull_requests: HashSet<String>,
    /// Links still to be checked with GitHub, oldest first, one check at a time.
    link_checks: VecDeque<LinkCheck>,
    checking_link: bool,
    /// The pull request each Terminal's command or turn last opened.
    opened_by_terminal: BTreeMap<u32, (SystemTime, u32)>,
    pub show_settings: bool,
    pub sidebar_width: Option<f32>,
    /// The Files view's share of the sidebar's height; `None` is [`DEFAULT_FILES_FRACTION`].
    pub files_fraction: Option<f32>,
    /// Whether the Files view is collapsed to its header bar, by a double-click on its handle.
    pub files_collapsed: bool,
    pub tools_width: Option<f32>,
    pub layouts: ProjectLayouts,
    pub last_half: BTreeMap<u32, Half>,
    pub folder_layouts: BTreeMap<String, ProjectLayout>,
    pub folder_last_half: BTreeMap<String, Half>,
    pub ssh_layouts: BTreeMap<String, ProjectLayout>,
    pub ssh_last_half: BTreeMap<String, Half>,
    pub open_error: Option<String>,
    /// Whether Oxide's window is in front; in the background no Terminal is being looked at.
    window_active: bool,
    /// The Terminal the centre last drew: Settings or the Code half may stand in its place.
    drawn_terminal: Option<u32>,
    /// An Oxide-styled "Quit Oxide?" dialog is waiting for an answer, so another quit request waits.
    quit_prompt_open: bool,
    /// Tabs whose "Close terminal?" check or dialog is still open, so a repeated request waits.
    closing_tabs: BTreeSet<u32>,
    /// Repositories already queued for automatic registration from a Terminal cwd.
    auto_discovered_repos: HashSet<String>,
    /// Last reported remote POSIX folder per managed SSH tab id.
    remote_folders: HashMap<u32, String>,
    _layout_save_task: Option<Task<()>>,
}

impl WorkspaceModel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let restored = read_session(&storage);

        let (
            tabs,
            selected_tab_id,
            next_tab_id,
            last_half,
            folded_projects,
            folded_ssh_hosts,
            ssh_states,
        ) = if let Some(snap) = restored {
            let mut ssh_states = BTreeMap::new();
            let tabs: Vec<TerminalTab> = snap
                .terminals
                .tabs
                .into_iter()
                .map(|t| {
                    let ssh = t.ssh.map(|s| {
                        ssh_states
                            .entry(s.connection_key.clone())
                            .or_insert(SshConnectionState::Disconnected);
                        oxide_core::TerminalSshHost {
                            connection_key: s.connection_key,
                            alias: s.alias,
                            endpoint: s.endpoint,
                        }
                    });
                    TerminalTab {
                        id: t.id,
                        shell_id: None,
                        project_id: t.project_id,
                        folder: read_terminal_cwd(&storage, t.id),
                        repository: None,
                        ssh,
                        remote_session_id: t.remote_session_id,
                        name: t.name,
                        custom_name: t.custom_name,
                        running: None,
                        status: None,
                    }
                })
                .collect();
            (
                tabs,
                snap.terminals.selected_id,
                snap.terminals.next_id,
                snap.last_half,
                snap.folded.into_iter().collect(),
                snap.folded_ssh.into_iter().collect(),
                ssh_states,
            )
        } else {
            let default_tab = TerminalTab {
                id: 1,
                shell_id: None,
                project_id: None,
                folder: None,
                repository: None,
                ssh: None,
                remote_session_id: None,
                name: "Terminal 1".to_string(),
                custom_name: false,
                running: None,
                status: None,
            };
            (
                vec![default_tab],
                Some(1),
                2,
                BTreeMap::new(),
                BTreeSet::new(),
                BTreeSet::new(),
                BTreeMap::new(),
            )
        };

        let sidebar_width = preferences::sidebar_width(&storage);
        let tools_width = preferences::tools_width(&storage);
        let files_fraction = preferences::files_fraction(&storage);
        let layouts = preferences::split_layouts(&storage);

        let model = Self {
            projects: Vec::new(),
            tabs,
            selected_tab_id,
            next_tab_id,
            folded_projects,
            folded_ssh_hosts,
            ssh_states,
            ssh_transport_modes: BTreeMap::new(),
            show_sidebar: preferences::sidebar_visible(&storage),
            focus_mode: false,
            panel_priority: LayoutPriority::Tools,
            docks: BTreeMap::new(),
            shown_pull_requests: HashSet::new(),
            link_checks: VecDeque::new(),
            checking_link: false,
            opened_by_terminal: BTreeMap::new(),
            show_settings: false,
            sidebar_width,
            files_fraction,
            files_collapsed: false,
            tools_width,
            layouts,
            last_half,
            folder_layouts: BTreeMap::new(),
            folder_last_half: BTreeMap::new(),
            ssh_layouts: BTreeMap::new(),
            ssh_last_half: BTreeMap::new(),
            open_error: None,
            window_active: true,
            drawn_terminal: None,
            quit_prompt_open: false,
            closing_tabs: BTreeSet::new(),
            auto_discovered_repos: HashSet::new(),
            remote_folders: HashMap::new(),
            _layout_save_task: None,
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
                    let mut prefetched = Vec::new();
                    if let Some(pid) = this.selected_project().map(|p| p.id) {
                        prefetched.push(pid);
                        GithubProjectCache::prefetch_for_target(GithubTarget::Project(pid), cx);
                    }
                    for tab in &this.tabs {
                        if prefetched.len() >= 3 {
                            break;
                        }
                        if let Some(pid) = tab.project_id
                            && !prefetched.contains(&pid)
                            && this.projects.iter().any(|p| p.id == pid && !p.hidden)
                        {
                            prefetched.push(pid);
                            GithubProjectCache::prefetch_for_target(GithubTarget::Project(pid), cx);
                        }
                    }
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

    pub fn toggle_focus_mode(&mut self, cx: &mut Context<Self>) {
        self.show_settings = false;
        self.focus_mode = !self.focus_mode;
        cx.notify();
    }

    pub(super) fn panel_layout(&self, width: f32) -> WorkspaceLayout {
        workspace_layout(
            width,
            self.sidebar_width,
            self.tools_width,
            self.show_tools() && !self.show_settings,
            self.sidebar_requested() && !self.show_settings,
            self.panel_priority,
            false,
        )
    }

    fn sidebar_requested(&self) -> bool {
        self.show_sidebar && !self.focus_mode
    }

    /// Settings hide the sidebar, so from there this closes them and shows it.
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let show_settings = std::mem::take(&mut self.show_settings);
        if show_settings || !self.sidebar_requested() {
            self.show_sidebar(cx);
        } else {
            self.show_sidebar = false;
            preferences::set_sidebar_visible(&CoreGlobal::read(cx).storage, false);
            cx.notify();
        }
    }

    fn dock(&self) -> Dock {
        self.docks
            .get(&self.selected_tab_id)
            .copied()
            .unwrap_or_default()
    }

    fn dock_mut(&mut self) -> &mut Dock {
        self.docks.entry(self.selected_tab_id).or_default()
    }

    /// Whether the selected Terminal's right dock (Issues / Pull requests) is open.
    pub fn show_tools(&self) -> bool {
        !self.focus_mode && self.dock().open
    }

    /// The Surface the selected Terminal's right dock shows.
    pub fn active_tool(&self) -> RightTool {
        self.dock().tool
    }

    fn prepare_dock(&mut self) {
        self.panel_priority = LayoutPriority::Tools;
        if std::mem::take(&mut self.focus_mode) {
            self.show_sidebar = false;
        }
    }

    pub fn toggle_tools(&mut self, cx: &mut Context<Self>) {
        let show_settings = std::mem::take(&mut self.show_settings);
        let open = show_settings || !self.show_tools();
        self.prepare_dock();
        self.dock_mut().open = open;
        cx.notify();
    }

    /// Navigation within a dock never pins a temporary preview.
    pub(super) fn switch_tool(&mut self, tool: RightTool, cx: &mut Context<Self>) {
        self.dock_mut().tool = tool;
        cx.notify();
    }

    pub fn select_tool(&mut self, tool: RightTool, cx: &mut Context<Self>) {
        self.prepare_dock();
        *self.dock_mut() = Dock { open: true, tool };
        self.show_settings = false;
        cx.notify();
    }

    /// Opens the dock of the Terminal that showed a new pull request on it, without selecting
    /// the Terminal or moving focus.
    pub fn pull_request_sighted(
        &mut self,
        tab_id: u32,
        sighting: PullRequestSighting,
        cx: &mut Context<Self>,
    ) {
        if !preferences::auto_open_pull_requests(&CoreGlobal::read(cx).storage) {
            return;
        }
        let Some(project_id) = self.visible_project_of(tab_id) else {
            return;
        };
        match sighting {
            PullRequestSighting::Link { url, since } => {
                let check = LinkCheck {
                    tab_id,
                    project_id,
                    url,
                    since,
                };
                self.confirm_shown_link(check, cx);
            }
            PullRequestSighting::TurnEnded { since } => {
                self.look_on_branch(tab_id, project_id, since, cx);
            }
        }
    }

    fn visible_project_of(&self, tab_id: u32) -> Option<u32> {
        let project_id = self.tabs.iter().find(|t| t.id == tab_id)?.project_id?;
        let hidden = self.projects.iter().any(|p| p.id == project_id && p.hidden);
        (!hidden).then_some(project_id)
    }

    /// Terminal output is untrusted and may print any number of links, so they wait their turn
    /// and only the latest are kept: a new pull request is printed last.
    fn confirm_shown_link(&mut self, check: LinkCheck, cx: &mut Context<Self>) {
        if self.link_checks.len() == MAX_QUEUED_LINK_CHECKS {
            self.link_checks.pop_front();
        }
        self.link_checks.push_back(check);
        self.check_next_link(cx);
    }

    fn check_next_link(&mut self, cx: &mut Context<Self>) {
        if self.checking_link {
            return;
        }
        let check = loop {
            let Some(check) = self.link_checks.pop_front() else {
                return;
            };
            // The first Terminal to show it is the one that opens it.
            if !self.shown_pull_requests.contains(&check.url) {
                break check;
            }
        };
        let LinkCheck {
            tab_id,
            project_id,
            url,
            since,
        } = check;
        self.checking_link = true;
        self.shown_pull_requests.insert(url.clone());
        let link = url.clone();
        run_core(
            cx,
            move |core| core.new_pull_request(project_id, &link, since),
            move |this, result, cx| {
                this.checking_link = false;
                match result {
                    Ok(Some(number)) => {
                        this.open_new_pull_request(tab_id, project_id, number, since, cx);
                    }
                    // Not this Terminal's to open: another one may still show it.
                    Ok(None) => {
                        this.shown_pull_requests.remove(&url);
                    }
                    Err(err) => {
                        oxide_core::diag::best_effort(
                            "checking a pull request link",
                            Err::<(), _>(err),
                        );
                        this.shown_pull_requests.remove(&url);
                    }
                }
                this.check_next_link(cx);
            },
        )
        .detach();
    }

    /// For an agent that opened a pull request without showing its link: the one of the branch
    /// its Terminal is on, unless another running agent is on that branch too.
    fn look_on_branch(
        &mut self,
        tab_id: u32,
        project_id: u32,
        since: SystemTime,
        cx: &mut Context<Self>,
    ) {
        let folder_of = |tab: &TerminalTab| tab.folder.as_ref().map(PathBuf::from);
        let Some(folder) = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(folder_of)
        else {
            return;
        };
        let other_agents: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter(|t| t.id != tab_id && t.project_id == Some(project_id))
            .filter(|t| t.running.as_ref().is_some_and(|r| r.agent.is_some()))
            .filter_map(folder_of)
            .collect();
        run_core(
            cx,
            move |core| {
                let Some(branch) = core.folder_branch(&folder) else {
                    return Ok(None);
                };
                let shared = other_agents
                    .iter()
                    .any(|other| core.folder_branch(other).as_ref() == Some(&branch));
                if shared {
                    return Ok(None);
                }
                core.new_pull_request_on_branch(project_id, &folder, since)
            },
            move |this, result, cx| match result {
                Ok(Some(found)) => {
                    if this.shown_pull_requests.insert(found.url) {
                        this.open_new_pull_request(tab_id, project_id, found.number, since, cx);
                    }
                }
                Ok(None) => {}
                Err(err) => oxide_core::diag::best_effort(
                    "looking for a new pull request",
                    Err::<(), _>(err),
                ),
            },
        )
        .detach();
    }

    fn open_new_pull_request(
        &mut self,
        tab_id: u32,
        project_id: u32,
        number: u32,
        since: SystemTime,
        cx: &mut Context<Self>,
    ) {
        if self.visible_project_of(tab_id) != Some(project_id)
            || !preferences::auto_open_pull_requests(&CoreGlobal::read(cx).storage)
        {
            return;
        }
        // Of several from one command or turn, the last one stays open, whatever order the
        // checks come back in.
        if self
            .opened_by_terminal
            .get(&tab_id)
            .is_some_and(|&(when, last)| when == since && last > number)
        {
            return;
        }
        self.opened_by_terminal.insert(tab_id, (since, number));
        self.docks.insert(
            Some(tab_id),
            Dock {
                open: true,
                tool: RightTool::PullRequests,
            },
        );
        cx.emit(PullRequestOpened {
            terminal_id: tab_id,
            project_id,
            number,
        });
        cx.notify();
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.show_settings = !self.show_settings;
        cx.notify();
    }

    /// Shows the sidebar, and so the Files view, if it is hidden.
    pub fn show_sidebar(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.focus_mode) {
            self.dock_mut().open = false;
        }
        self.show_settings = false;
        self.panel_priority = LayoutPriority::Sidebar;
        self.show_sidebar = true;
        preferences::set_sidebar_visible(&CoreGlobal::read(cx).storage, true);
        cx.notify();
    }

    /// The Files view's share of the sidebar's height, for laying it out.
    pub fn files_fraction(&self) -> f32 {
        self.files_fraction.unwrap_or(DEFAULT_FILES_FRACTION)
    }

    /// Whether the Files view is collapsed to its header bar.
    pub fn files_collapsed(&self) -> bool {
        self.files_collapsed
    }

    /// Sets the Files view's share of the sidebar's height; `None` restores the default. Any
    /// drag or reset expands the Files view out of its collapsed state.
    pub fn set_files_fraction(&mut self, fraction: Option<f32>, cx: &mut Context<Self>) {
        let fraction = fraction
            .filter(|f| f.is_finite())
            .map(|f| (f.clamp(MIN_FILES_FRACTION, MAX_FILES_FRACTION) * 1000.0).round() / 1000.0);
        if self.files_fraction == fraction && !self.files_collapsed {
            return;
        }
        self.files_fraction = fraction;
        self.files_collapsed = false;
        if fraction.is_some() {
            self.schedule_layout_save(cx);
        } else {
            preferences::set_files_fraction(&CoreGlobal::read(cx).storage, None);
        }
        cx.notify();
    }

    /// Double-click on the Files handle: collapse the Files view to its header bar while it
    /// rests at the default height, and restore the default height otherwise.
    pub fn toggle_files_snap(&mut self, cx: &mut Context<Self>) {
        let at_default =
            !self.files_collapsed && (self.files_fraction() - DEFAULT_FILES_FRACTION).abs() < 0.01;
        if at_default {
            self.files_collapsed = true;
        } else {
            self.files_collapsed = false;
            self.files_fraction = None;
            preferences::set_files_fraction(&CoreGlobal::read(cx).storage, None);
        }
        cx.notify();
    }

    pub fn open_terminal(&mut self, project_id: Option<u32>, cx: &mut Context<Self>) {
        self.open_terminal_with_folder(project_id, None, cx);
    }

    pub fn open_terminal_for_project(&mut self, project_id: u32, cx: &mut Context<Self>) {
        self.open_terminal(Some(project_id), cx);
        run_core(
            cx,
            move |core| core.mark_project_used(project_id),
            |this, result, cx| {
                if let Ok(updated) = result {
                    if let Some(existing) = this.projects.iter_mut().find(|p| p.id == updated.id) {
                        *existing = updated;
                    } else {
                        this.projects.push(updated);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn open_terminal_with_folder(
        &mut self,
        project_id: Option<u32>,
        folder: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        let tab = TerminalTab {
            id,
            shell_id: None,
            project_id,
            folder,
            repository: None,
            ssh: None,
            remote_session_id: None,
            name: format!("Terminal {id}"),
            custom_name: false,
            running: None,
            status: None,
        };
        self.tabs.push(tab);
        self.selected_tab_id = Some(id);
        self.show_settings = false;
        if let Some(pid) = project_id {
            self.folded_projects.remove(&pid);
            GithubProjectCache::prefetch_for_target(GithubTarget::Project(pid), cx);
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
    }

    pub fn open_ssh_terminal(
        &mut self,
        ssh: oxide_core::TerminalSshHost,
        cx: &mut Context<Self>,
    ) -> TerminalTab {
        let id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.saturating_add(1);
        let connection_key = ssh.connection_key.clone();
        let tab = TerminalTab {
            id,
            shell_id: None,
            project_id: None,
            folder: None,
            repository: None,
            name: format!("Terminal {id}"),
            ssh: Some(ssh),
            remote_session_id: None,
            custom_name: false,
            running: None,
            status: None,
        };
        self.tabs.push(tab.clone());
        self.selected_tab_id = Some(id);
        self.show_settings = false;
        self.folded_ssh_hosts.remove(&connection_key);
        self.ssh_states
            .insert(connection_key, SshConnectionState::Connected);
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
        tab
    }

    pub fn select_terminal(&mut self, tab_id: u32, cx: &mut Context<Self>) {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return;
        }
        self.selected_tab_id = Some(tab_id);
        self.show_settings = false;
        if let Some(project_id) = self.selected_tab().and_then(|t| t.project_id) {
            self.folded_projects.remove(&project_id);
        }
        if let Some(key) = self
            .selected_tab()
            .and_then(|t| t.ssh.as_ref().map(|s| s.connection_key.clone()))
        {
            self.folded_ssh_hosts.remove(&key);
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
    }

    pub fn rename_terminal(&mut self, tab_id: u32, new_name: &str, cx: &mut Context<Self>) {
        let trimmed = new_name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.name = trimmed;
            tab.custom_name = true;
            self.persist_session(&CoreGlobal::read(cx).storage);
            cx.notify();
        }
    }

    pub fn close_terminal(&mut self, tab_id: u32, cx: &mut Context<Self>) {
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let removed = self.tabs.remove(pos);
        self.docks.remove(&Some(tab_id));
        self.opened_by_terminal.remove(&tab_id);
        self.remote_folders.remove(&tab_id);
        if let Some(shell_id) = removed.shell_id {
            run_core(
                cx,
                move |core| {
                    oxide_core::diag::best_effort("close terminal", core.close_terminal(shell_id));
                },
                |_, _, _| {},
            )
            .detach();
        }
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

    /// Closes a Terminal, first asking with a native dialog when programs besides its shell still
    /// run in it, since closing it ends them.
    pub fn request_close_terminal(
        &mut self,
        tab_id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_close_terminals(vec![tab_id], window, cx);
    }

    /// Closes every Terminal of a Project, asking first as [`Self::request_close_terminal`] does.
    pub fn request_close_project_terminals(
        &mut self,
        project_id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self
            .tabs
            .iter()
            .filter(|t| t.project_id == Some(project_id))
            .map(|t| t.id)
            .collect();
        self.confirm_close_terminals(ids, window, cx);
    }

    /// Closes every Terminal of an SSH host, asking first as [`Self::request_close_terminal`] does.
    pub fn request_close_ssh_terminals(
        &mut self,
        connection_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self
            .tabs
            .iter()
            .filter(|t| {
                t.ssh
                    .as_ref()
                    .is_some_and(|s| s.connection_key == connection_key)
            })
            .map(|t| t.id)
            .collect();
        self.confirm_close_terminals(ids, window, cx);
    }

    fn confirm_close_terminals(
        &mut self,
        tab_ids: Vec<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A tab already waiting for its answer is not asked about twice.
        let tab_ids: Vec<u32> = tab_ids
            .into_iter()
            .filter(|id| !self.closing_tabs.contains(id))
            .collect();
        if tab_ids.is_empty() {
            return;
        }
        let shells = self.shell_ids(|tab| tab_ids.contains(&tab.id));
        if shells.is_empty() {
            for id in tab_ids {
                self.close_terminal(id, cx);
            }
            return;
        }
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let ssh_running_programs: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| tab_ids.contains(&t.id) && t.ssh.is_some() && t.shell_id.is_some())
            .filter_map(|t| t.running.as_ref().map(|r| r.command.clone()))
            .collect();
        let count = tab_ids.len();
        self.closing_tabs.extend(tab_ids.iter().copied());
        cx.spawn_in(window, async move |this, cx: &mut AsyncWindowContext| {
            let mut programs = cx
                .background_executor()
                .spawn(async move { core.terminal_running_programs(&shells) })
                .await;
            for cmd in ssh_running_programs {
                if !programs.contains(&cmd) {
                    programs.push(cmd);
                }
            }
            if programs.is_empty() {
                let _updated = this.update(cx, |m, cx| {
                    for id in tab_ids {
                        m.closing_tabs.remove(&id);
                        m.close_terminal(id, cx);
                    }
                });
                return;
            }
            let message = if count == 1 {
                "Close this terminal?".to_string()
            } else {
                format!("Close {count} terminals?")
            };
            let detail = format!(
                "Still running: {}.\nClosing stops these processes.",
                program_list(&programs)
            );
            let opened = this.update_in(cx, |_, window, cx| {
                let this_ok = this.clone();
                let this_cancel = this.clone();
                let ids_ok = tab_ids.clone();
                let ids_cancel = tab_ids.clone();
                open_confirm_modal(
                    window,
                    cx,
                    "close-terminals-prompt",
                    message,
                    detail,
                    "Close",
                    move |_, cx| {
                        let _updated = this_ok.update(cx, |m, cx| {
                            for id in &ids_ok {
                                m.closing_tabs.remove(id);
                                m.close_terminal(*id, cx);
                            }
                        });
                    },
                    move |_, cx| {
                        let _updated = this_cancel.update(cx, |m, _| {
                            for id in &ids_cancel {
                                m.closing_tabs.remove(id);
                            }
                        });
                    },
                );
            });
            if opened.is_err() {
                let _cleared = this.update(cx, |m, _| {
                    for id in tab_ids {
                        m.closing_tabs.remove(&id);
                    }
                });
            }
        })
        .detach();
    }

    /// The live shells of the tabs `keep` picks.
    fn shell_ids(&self, keep: impl Fn(&TerminalTab) -> bool) -> Vec<u32> {
        self.tabs
            .iter()
            .filter(|t| keep(t))
            .filter_map(|t| t.shell_id)
            .collect()
    }

    pub fn toggle_project_fold(&mut self, project_id: u32, cx: &mut Context<Self>) {
        if !self.folded_projects.remove(&project_id) {
            self.folded_projects.insert(project_id);
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
    }

    pub fn toggle_ssh_host_fold(&mut self, connection_key: &str, cx: &mut Context<Self>) {
        if !self.folded_ssh_hosts.remove(connection_key) {
            self.folded_ssh_hosts.insert(connection_key.to_string());
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
    }

    pub fn ssh_host_state(&self, connection_key: &str) -> SshConnectionState {
        self.ssh_states
            .get(connection_key)
            .copied()
            .unwrap_or(SshConnectionState::Connected)
    }

    pub fn set_ssh_host_state(
        &mut self,
        connection_key: &str,
        state: SshConnectionState,
        cx: &mut Context<Self>,
    ) {
        if self.ssh_states.get(connection_key).copied() != Some(state) {
            self.ssh_states.insert(connection_key.to_string(), state);
            cx.notify();
        }
    }

    pub fn ssh_transport_mode(
        &self,
        connection_key: &str,
    ) -> Option<&oxide_core::SshTransportMode> {
        self.ssh_transport_modes.get(connection_key)
    }

    pub fn set_ssh_transport_mode(
        &mut self,
        connection_key: &str,
        mode: oxide_core::SshTransportMode,
        cx: &mut Context<Self>,
    ) {
        self.ssh_transport_modes
            .insert(connection_key.to_string(), mode);
        cx.notify();
    }

    pub fn set_tab_remote_session_id(
        &mut self,
        tab_id: u32,
        remote_session_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
            && tab.remote_session_id != remote_session_id
        {
            tab.remote_session_id = remote_session_id;
            self.persist_session(&CoreGlobal::read(cx).storage);
            cx.notify();
        }
    }

    pub fn reorder_sidebar_entry(
        &mut self,
        source: SidebarTopKey,
        target_slot: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !reorder_top_level_entry(&mut self.tabs, &self.projects, source, target_slot) {
            return false;
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
        true
    }

    pub fn reorder_project_terminal(
        &mut self,
        project_id: u32,
        tab_id: u32,
        target_slot: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !reorder_project_terminal(
            &mut self.tabs,
            &self.projects,
            project_id,
            tab_id,
            target_slot,
        ) {
            return false;
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
        true
    }

    pub fn reorder_ssh_terminal(
        &mut self,
        connection_key: &str,
        tab_id: u32,
        target_slot: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if !reorder_ssh_terminal(&mut self.tabs, connection_key, tab_id, target_slot) {
            return false;
        }
        self.persist_session(&CoreGlobal::read(cx).storage);
        cx.notify();
        true
    }

    pub fn add_terminal_as_project(&mut self, tab_id: u32, cx: &mut Context<Self>) {
        let Some(shell_id) = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.shell_id)
        else {
            return;
        };
        run_core(
            cx,
            move |core| core.add_terminal_project(shell_id),
            move |this, result, cx| {
                if let Ok(project) = result {
                    let pid = project.id;
                    if let Some(existing) = this.projects.iter_mut().find(|p| p.id == pid) {
                        *existing = project;
                    } else {
                        this.projects.push(project);
                    }
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.project_id = Some(pid);
                    }
                    this.persist_session(&CoreGlobal::read(cx).storage);
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn step_terminal_in_order(
        &mut self,
        order: &[u32],
        direction: isize,
        cx: &mut Context<Self>,
    ) {
        if order.len() < 2 {
            return;
        }
        let Some(current_id) = self.selected_tab_id else {
            return;
        };
        let Some(ix) = order.iter().position(|&id| id == current_id) else {
            return;
        };
        let len = order.len() as isize;
        let next = ((ix as isize + direction).rem_euclid(len)) as usize;
        self.select_terminal(order[next], cx);
    }

    /// Selects the Terminal at 0-based `index` in sidebar display order, unfolding its Project
    /// group if folded. Returns `false` if `index` is out of range.
    pub fn select_terminal_at_index(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let entries = sidebar_entries(&self.tabs, &self.projects);
        let order = sidebar_order(&entries);
        let Some(tab) = order.get(index) else {
            return false;
        };
        self.select_terminal(tab.id, cx);
        true
    }

    /// Returns the next Terminal needing attention in sidebar order, prioritizing
    /// `NeedsInput`, then `Failed`, then `Done`.
    pub fn next_attention_terminal_id(&self) -> Option<u32> {
        let entries = sidebar_entries(&self.tabs, &self.projects);
        let order = sidebar_order(&entries);
        let current_ix = self
            .selected_tab_id
            .and_then(|id| order.iter().position(|t| t.id == id));

        for target in [
            TerminalStatus::NeedsInput,
            TerminalStatus::Failed,
            TerminalStatus::Done,
        ] {
            let matching: Vec<usize> = order
                .iter()
                .enumerate()
                .filter_map(|(ix, tab)| (tab.status == Some(target)).then_some(ix))
                .collect();
            if !matching.is_empty() {
                let chosen = match current_ix {
                    Some(cur) => matching
                        .iter()
                        .copied()
                        .find(|&ix| ix > cur)
                        .unwrap_or(matching[0]),
                    None => matching[0],
                };
                return Some(order[chosen].id);
            }
        }
        None
    }

    /// Selects the next Terminal needing attention, unfolding its Project group if folded.
    pub fn select_next_attention_terminal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.next_attention_terminal_id() else {
            return false;
        };
        self.select_terminal(id, cx);
        true
    }

    /// Returns the last reported remote POSIX folder for an SSH Terminal tab, if known.
    pub fn remote_folder(&self, tab_id: u32) -> Option<&str> {
        self.remote_folders.get(&tab_id).map(String::as_str)
    }

    pub fn update_terminal_place(
        &mut self,
        tab_id: u32,
        place: TerminalPlace,
        cx: &mut Context<Self>,
    ) {
        let mut ssh_remote_folder = None;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            let changed_pid = tab.project_id != place.project_id;
            let discover_repo = if place.project_id.is_none() {
                place.repository.clone()
            } else {
                None
            };
            if tab.ssh.is_some() {
                tab.folder = None;
                ssh_remote_folder = Some(if place.folder.is_empty() {
                    None
                } else {
                    Some(place.folder)
                });
            } else if place.folder.is_empty() {
                tab.folder = None;
            } else {
                tab.folder = Some(place.folder);
            }
            tab.project_id = place.project_id;
            tab.repository = place.repository;
            if changed_pid && let Some(pid) = place.project_id {
                GithubProjectCache::prefetch_for_target(GithubTarget::Project(pid), cx);
            }
            if let Some(repo) = discover_repo
                && cx.has_global::<CoreGlobal>()
                && self.auto_discovered_repos.insert(repo.clone())
            {
                run_core(
                    cx,
                    move |core| core.discover_project(&repo),
                    |this, result, cx| {
                        if let Ok(projects) = result {
                            this.projects = projects;
                            cx.notify();
                        }
                    },
                )
                .detach();
            }
            if let Some(folder_opt) = ssh_remote_folder {
                match folder_opt {
                    Some(folder) => {
                        self.remote_folders.insert(tab_id, folder);
                    }
                    None => {
                        self.remote_folders.remove(&tab_id);
                    }
                }
            }
            cx.notify();
        }
    }

    pub fn set_terminal_running(
        &mut self,
        tab_id: u32,
        running: Option<RunningProgram>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
            && tab.running != running
        {
            tab.running = running;
            cx.notify();
        }
    }

    /// Whether the user is looking at this Terminal right now.
    fn is_watched(&self, tab_id: u32) -> bool {
        self.window_active
            && !self.show_settings
            && self.selected_tab_id == Some(tab_id)
            && self.drawn_terminal == Some(tab_id)
    }

    pub(super) fn drawn_terminal(&self) -> Option<u32> {
        self.drawn_terminal
    }

    /// Told by the shell, which alone knows what the window's width leaves room for.
    pub(super) fn set_drawn_terminal(&mut self, tab_id: Option<u32>, cx: &mut Context<Self>) {
        if self.drawn_terminal != tab_id {
            self.drawn_terminal = tab_id;
            self.acknowledge_watched();
            cx.notify();
        }
    }

    /// Drops the alert of the Terminal now on screen, if any: the user has seen it.
    fn acknowledge_watched(&mut self) {
        let Some(id) = self.selected_tab_id.filter(|id| self.is_watched(*id)) else {
            return;
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id)
            && tab.status.is_some_and(TerminalStatus::is_alert)
        {
            tab.status = None;
        }
    }

    pub fn set_terminal_status(
        &mut self,
        tab_id: u32,
        status: Option<TerminalStatus>,
        cx: &mut Context<Self>,
    ) {
        let watched = self.is_watched(tab_id);
        let status = status.filter(|s| !(watched && s.is_alert()));
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
            && tab.status != status
        {
            tab.status = status;
            cx.notify();
        }
    }

    /// Whether Oxide's window is the one in front.
    pub fn set_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.window_active = active;
        self.acknowledge_watched();
        cx.notify();
    }

    pub fn set_terminal_shell_id(&mut self, tab_id: u32, shell_id: u32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.shell_id = Some(shell_id);
            cx.notify();
        }
    }

    fn schedule_layout_save(&mut self, cx: &mut Context<Self>) {
        self._layout_save_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _updated = weak.update(cx, |this, cx| {
                this._layout_save_task = None;
                this.flush_pending_layout(cx);
            });
        }));
    }

    /// Immediately persists sidebar/tools/split layout sizes to [`UiStorage`].
    pub fn flush_pending_layout(&self, cx: &App) {
        let storage = &CoreGlobal::read(cx).storage;
        preferences::set_sidebar_width(storage, self.sidebar_width);
        preferences::set_tools_width(storage, self.tools_width);
        preferences::set_files_fraction(storage, self.files_fraction);
        preferences::set_split_layouts(storage, &self.layouts);
    }

    pub fn active_code_target(&self) -> Option<CodeTarget> {
        if let Some(project) = self.selected_project() {
            return Some(CodeTarget::Project(project.id));
        }
        let tab = self.selected_tab()?;
        if let Some(ssh) = &tab.ssh {
            return Some(CodeTarget::SshHost(ssh.connection_key.clone()));
        }
        tab.folder
            .as_ref()
            .map(|folder| CodeTarget::Folder(folder.clone()))
    }

    pub fn layout_for_target(&self, target: &CodeTarget) -> ProjectLayout {
        match target {
            CodeTarget::Project(pid) => self.layouts.get(pid).copied().unwrap_or_default(),
            CodeTarget::Folder(folder) => {
                self.folder_layouts.get(folder).copied().unwrap_or_default()
            }
            CodeTarget::SshHost(key) => self.ssh_layouts.get(key).copied().unwrap_or_default(),
        }
    }

    pub fn last_half_for_target(&self, target: &CodeTarget) -> Half {
        match target {
            CodeTarget::Project(pid) => self.last_half.get(pid).copied().unwrap_or(Half::Terminal),
            CodeTarget::Folder(folder) => self
                .folder_last_half
                .get(folder)
                .copied()
                .unwrap_or(Half::Terminal),
            CodeTarget::SshHost(key) => self
                .ssh_last_half
                .get(key)
                .copied()
                .unwrap_or(Half::Terminal),
        }
    }

    pub fn set_target_split_divider(
        &mut self,
        target: &CodeTarget,
        divider: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        let entry = match target {
            CodeTarget::Project(pid) => self.layouts.entry(*pid).or_default(),
            CodeTarget::Folder(folder) => self.folder_layouts.entry(folder.clone()).or_default(),
            CodeTarget::SshHost(key) => self.ssh_layouts.entry(key.clone()).or_default(),
        };
        if entry.divider == divider {
            return;
        }
        entry.divider = divider;
        if matches!(target, CodeTarget::Project(_)) {
            if divider.is_some() {
                self.schedule_layout_save(cx);
            } else {
                self._layout_save_task = None;
                self.persist_layouts(cx);
            }
        }
        cx.notify();
    }

    pub fn set_sidebar_width(&mut self, width: Option<f32>, cx: &mut Context<Self>) {
        let rounded = width.map(|w| w.round());
        if self.sidebar_width == rounded {
            return;
        }
        self.sidebar_width = rounded;
        if rounded.is_some() {
            self.schedule_layout_save(cx);
        } else {
            self._layout_save_task = None;
            preferences::set_sidebar_width(&CoreGlobal::read(cx).storage, None);
        }
        cx.notify();
    }

    pub fn set_tools_width(&mut self, width: Option<f32>, cx: &mut Context<Self>) {
        let rounded = width.map(|w| w.round());
        if self.tools_width == rounded {
            return;
        }
        self.tools_width = rounded;
        if rounded.is_some() {
            self.schedule_layout_save(cx);
        } else {
            self._layout_save_task = None;
            preferences::set_tools_width(&CoreGlobal::read(cx).storage, None);
        }
        cx.notify();
    }

    pub fn dismiss_open_error(&mut self, cx: &mut Context<Self>) {
        if self.open_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn toggle_maximize_half(&mut self, half: Half, cx: &mut Context<Self>) {
        let Some(target) = self.active_code_target() else {
            return;
        };
        match &target {
            CodeTarget::Project(pid) => {
                let entry = self.layouts.entry(*pid).or_default();
                entry.maximized = if entry.maximized == Some(half) {
                    None
                } else {
                    Some(half)
                };
                self.last_half.insert(*pid, half);
                self.persist_layouts(cx);
                self.persist_session(&CoreGlobal::read(cx).storage);
            }
            CodeTarget::Folder(folder) => {
                let entry = self.folder_layouts.entry(folder.clone()).or_default();
                entry.maximized = if entry.maximized == Some(half) {
                    None
                } else {
                    Some(half)
                };
                self.folder_last_half.insert(folder.clone(), half);
            }
            CodeTarget::SshHost(key) => {
                let entry = self.ssh_layouts.entry(key.clone()).or_default();
                entry.maximized = if entry.maximized == Some(half) {
                    None
                } else {
                    Some(half)
                };
                self.ssh_last_half.insert(key.clone(), half);
            }
        }
        cx.notify();
    }

    pub fn set_last_half(&mut self, half: Half, cx: &mut Context<Self>) {
        let Some(target) = self.active_code_target() else {
            return;
        };
        match target {
            CodeTarget::Project(pid) => {
                self.last_half.insert(pid, half);
                self.persist_session(&CoreGlobal::read(cx).storage);
            }
            CodeTarget::Folder(folder) => {
                self.folder_last_half.insert(folder, half);
            }
            CodeTarget::SshHost(key) => {
                self.ssh_last_half.insert(key, half);
            }
        }
        cx.notify();
    }

    /// Ensures the Code half is visible (clearing Terminal maximization if active) and focused
    /// as the most recently used half.
    pub fn reveal_code_half(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.active_code_target() else {
            return;
        };
        match target {
            CodeTarget::Project(pid) => {
                if let Some(entry) = self.layouts.get_mut(&pid)
                    && entry.maximized == Some(Half::Terminal)
                {
                    entry.maximized = None;
                    self.persist_layouts(cx);
                }
                self.last_half.insert(pid, Half::Code);
                self.persist_session(&CoreGlobal::read(cx).storage);
            }
            CodeTarget::Folder(folder) => {
                if let Some(entry) = self.folder_layouts.get_mut(&folder)
                    && entry.maximized == Some(Half::Terminal)
                {
                    entry.maximized = None;
                }
                self.folder_last_half.insert(folder, Half::Code);
            }
            CodeTarget::SshHost(key) => {
                if let Some(entry) = self.ssh_layouts.get_mut(&key)
                    && entry.maximized == Some(Half::Terminal)
                {
                    entry.maximized = None;
                }
                self.ssh_last_half.insert(key, Half::Code);
            }
        }
        cx.notify();
    }

    /// Ensures the Terminal half is visible (clearing Code maximization if active) and focused
    /// as the most recently used half.
    pub fn reveal_terminal_half(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.active_code_target() else {
            return;
        };
        match target {
            CodeTarget::Project(pid) => {
                if let Some(entry) = self.layouts.get_mut(&pid)
                    && entry.maximized == Some(Half::Code)
                {
                    entry.maximized = None;
                    self.persist_layouts(cx);
                }
                self.last_half.insert(pid, Half::Terminal);
                self.persist_session(&CoreGlobal::read(cx).storage);
            }
            CodeTarget::Folder(folder) => {
                if let Some(entry) = self.folder_layouts.get_mut(&folder)
                    && entry.maximized == Some(Half::Code)
                {
                    entry.maximized = None;
                }
                self.folder_last_half.insert(folder, Half::Terminal);
            }
            CodeTarget::SshHost(key) => {
                if let Some(entry) = self.ssh_layouts.get_mut(&key)
                    && entry.maximized == Some(Half::Code)
                {
                    entry.maximized = None;
                }
                self.ssh_last_half.insert(key, Half::Terminal);
            }
        }
        cx.notify();
    }

    fn persist_layouts(&self, cx: &App) {
        preferences::set_split_layouts(&CoreGlobal::read(cx).storage, &self.layouts);
    }

    /// Quits Oxide, first asking with an Oxide-styled confirmation modal when files have unsaved
    /// changes or programs besides the shells still run in the Terminals, since quitting ends them.
    /// True when this request started the quit flow; false when a quit prompt is already open.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.quit_prompt_open {
            return false;
        }
        self.flush_pending_layout(cx);
        let shells = self.shell_ids(|_| true);
        let ssh_running_programs: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.ssh.is_some() && t.shell_id.is_some())
            .filter_map(|t| t.running.as_ref().map(|r| r.command.clone()))
            .collect();
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        self.quit_prompt_open = true;
        cx.spawn_in(window, async move |this, cx: &mut AsyncWindowContext| {
            let (dirty_count, mut programs) = cx
                .background_executor()
                .spawn(async move {
                    (
                        core.dirty_editor_count(),
                        core.terminal_running_programs(&shells),
                    )
                })
                .await;
            for cmd in ssh_running_programs {
                if !programs.contains(&cmd) {
                    programs.push(cmd);
                }
            }
            let Some(detail) = quit_detail(dirty_count, &programs) else {
                let _updated = this.update(cx, |m, cx| {
                    m.quit_prompt_open = false;
                    cx.quit();
                });
                return;
            };
            let quit = if dirty_count == 0 {
                "Quit"
            } else {
                "Quit without saving"
            };
            let opened = this.update_in(cx, |_, window, cx| {
                let this_ok = this.clone();
                let this_cancel = this.clone();
                open_confirm_modal(
                    window,
                    cx,
                    "quit-oxide-prompt",
                    "Quit Oxide?".to_string(),
                    detail,
                    quit,
                    move |_, cx| {
                        let _updated = this_ok.update(cx, |m, cx| {
                            m.quit_prompt_open = false;
                            cx.quit();
                        });
                    },
                    move |_, cx| {
                        let _updated = this_cancel.update(cx, |m, _| {
                            m.quit_prompt_open = false;
                        });
                        // A cancelled quit also cancels the update restart that asked for it.
                        updates::cancel_restart(cx);
                    },
                );
            });
            if opened.is_err() {
                let _cleared = this.update(cx, |m, _| {
                    m.quit_prompt_open = false;
                });
                // The prompt never appeared, so nothing can confirm it: cancel the update
                // restart that asked for this quit, or a later plain quit relaunches Oxide.
                AsyncApp::update(cx, updates::cancel_restart);
            }
        })
        .detach();
        true
    }

    pub(super) fn persist_session(&self, storage: &UiStorage) {
        let snapshot = SessionSnapshot {
            terminals: PersistedTerminals {
                tabs: self
                    .tabs
                    .iter()
                    .map(|t| PersistedTerminalTab {
                        id: t.id,
                        project_id: t.project_id,
                        ssh: t.ssh.as_ref().map(|s| PersistedSshHost {
                            connection_key: s.connection_key.clone(),
                            alias: s.alias.clone(),
                            endpoint: s.endpoint.clone(),
                        }),
                        remote_session_id: t.remote_session_id.clone(),
                        name: t.name.clone(),
                        custom_name: t.custom_name,
                    })
                    .collect(),
                selected_id: self.selected_tab_id,
                next_id: self.next_tab_id,
            },
            last_half: self.last_half.clone(),
            folded: self.folded_projects.iter().copied().collect(),
            folded_ssh: self.folded_ssh_hosts.iter().cloned().collect(),
        };
        write_session(storage, &snapshot);
    }
}

use std::sync::Arc;

/// Opens an Oxide-styled destructive confirmation modal using `gpui-kit`'s `AlertDialog`.
///
/// Matches Oxide's other confirmation modals (such as stopping a Local server): warning icon,
/// `Cancel` focused by default, modal focus trap, `Escape` cancels, `Tab`/`Shift+Tab` navigates
/// between buttons, `Enter` activates the focused button, and backdrop clicks never confirm.
#[allow(clippy::too_many_arguments)]
fn open_confirm_modal(
    window: &mut Window,
    cx: &mut App,
    description_id: &'static str,
    title: String,
    detail: String,
    ok_label: &'static str,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
) {
    let warning_color = OxideTheme::read(cx).palette.warning;
    let settled = Rc::new(Cell::new(false));
    let settled_ok = Rc::clone(&settled);
    let settled_close = Rc::clone(&settled);
    let on_confirm = Rc::new(on_confirm);
    let on_cancel = Rc::new(on_cancel);
    let cancel_focus = cx.focus_handle();
    let ok_focus = cx.focus_handle();
    let cancel_focus_btn = cancel_focus;
    let ok_focus_btn = ok_focus.clone();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let settled_ok = Rc::clone(&settled_ok);
        let settled_close = Rc::clone(&settled_close);
        let settled_cancel_btn = Rc::clone(&settled_close);
        let on_confirm_cb = Rc::clone(&on_confirm);
        let on_confirm_btn = Rc::clone(&on_confirm);
        let settled_btn = Rc::clone(&settled_ok);
        let on_cancel_cb = Rc::clone(&on_cancel);
        let on_cancel_btn = Rc::clone(&on_cancel);
        let cancel_focus_btn = cancel_focus_btn.clone();
        let ok_focus_btn = ok_focus_btn.clone();
        let cancel_focus_key = cancel_focus_btn.clone();
        let ok_focus_key = ok_focus_btn.clone();
        alert
            .confirm()
            .icon(
                Icon::new(IconName::TriangleAlert)
                    .size(px(18.0))
                    .mt(px(2.0))
                    .text_color(warning_color),
            )
            .title(title.clone())
            .description(
                div()
                    .id(description_id)
                    .test_support()
                    .role(Role::Label)
                    .aria_label(SharedString::from(detail.clone()))
                    .child(detail.clone()),
            )
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(px(8.0))
                    .on_key_down(move |ev, window, cx| match ev.keystroke.key.as_str() {
                        "left" => {
                            cancel_focus_key.focus(window, cx);
                            cx.stop_propagation();
                        }
                        "right" => {
                            ok_focus_key.focus(window, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    })
                    .child(
                        Button::new("confirm-modal-cancel")
                            .outline()
                            .label("Cancel")
                            .track_focus(&cancel_focus_btn)
                            .on_click(move |_, window, cx| {
                                if !settled_cancel_btn.get() {
                                    settled_cancel_btn.set(true);
                                    on_cancel_btn(window, cx);
                                }
                                window.close_dialog(cx);
                            }),
                    )
                    .child(
                        Button::new("confirm-modal-ok")
                            .danger()
                            .label(ok_label)
                            .track_focus(&ok_focus_btn)
                            .on_click(move |_, window, cx| {
                                settled_btn.set(true);
                                on_confirm_btn(window, cx);
                                window.close_dialog(cx);
                            }),
                    ),
            )
            .on_ok(move |_, window, cx| {
                settled_ok.set(true);
                on_confirm_cb(window, cx);
                true
            })
            .on_close(move |_, window, cx| {
                if !settled_close.get() {
                    settled_close.set(true);
                    on_cancel_cb(window, cx);
                }
            })
    });
    ok_focus.focus(window, cx);
}

/// `programs` as a dialog names them: the first few, then how many more.
fn program_list(programs: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut list = programs
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if programs.len() > SHOWN {
        list.push_str(&format!(" and {} more", programs.len() - SHOWN));
    }
    list
}

/// What the "Quit Oxide?" dialog says, or `None` when there is nothing to lose by quitting.
fn quit_detail(dirty_count: u32, programs: &[String]) -> Option<String> {
    let mut lines = Vec::new();
    match dirty_count {
        0 => {}
        1 => lines.push("1 file has unsaved changes.".to_string()),
        n => lines.push(format!("{n} files have unsaved changes.")),
    }
    if !programs.is_empty() {
        lines.push(format!(
            "Still running in your terminals: {}. Quitting stops these processes.",
            program_list(programs)
        ));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_long_program_list_names_the_first_five_and_counts_the_rest() {
        assert_eq!(program_list(&names(&["node"])), "node");
        assert_eq!(
            program_list(&names(&["a", "b", "c", "d", "e", "f", "g"])),
            "a, b, c, d, e and 2 more"
        );
    }

    #[test]
    fn quitting_asks_only_when_files_or_programs_would_be_lost() {
        assert_eq!(quit_detail(0, &[]), None);
        assert_eq!(
            quit_detail(2, &[]).as_deref(),
            Some("2 files have unsaved changes.")
        );
        let both = quit_detail(1, &names(&["node"])).unwrap();
        assert!(both.starts_with("1 file has unsaved changes.\n"), "{both}");
        assert!(
            both.contains("Still running in your terminals: node."),
            "{both}"
        );
    }

    #[gpui_kit::test]
    async fn closing_a_terminal_clears_its_history_but_keeps_global_history(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage.clone(), cx);
        });

        let model = cx.new(WorkspaceModel::new);
        cx.run_until_parked();

        storage.write(&keys::terminal_session("1"), &"session".to_string());
        storage.write(&keys::terminal_history("1"), &vec!["echo tab1".to_string()]);
        storage.write(keys::TERMINAL_HISTORY, &vec!["echo global".to_string()]);

        model.update(cx, |m, cx| {
            m.close_terminal(1, cx);
        });
        cx.run_until_parked();

        assert_eq!(storage.read::<String>(&keys::terminal_session("1")), None);
        assert_eq!(
            storage.read::<Vec<String>>(&keys::terminal_history("1")),
            None
        );
        assert_eq!(
            storage.read::<Vec<String>>(keys::TERMINAL_HISTORY),
            Some(vec!["echo global".to_string()])
        );
    }

    #[gpui_kit::test]
    async fn reordering_terminals_persists_through_session_restore(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        use oxide_core::ProjectSummary;

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage.clone(), cx);
        });

        let model = cx.new(WorkspaceModel::new);
        cx.run_until_parked();

        model.update(cx, |m, cx| {
            m.projects = vec![ProjectSummary {
                id: 10,
                name: "oxide".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.open_terminal(None, cx);
            // Initial order: [1 (None), 2 (proj 10), 3 (proj 10), 4 (None)]
            assert!(m.reorder_project_terminal(10, 3, 0, cx));
            assert!(m.reorder_sidebar_entry(SidebarTopKey::Terminal(4), 0, cx));
        });
        cx.run_until_parked();

        let restored = cx.new(WorkspaceModel::new);
        cx.run_until_parked();
        restored.read_with(cx, |m, _| {
            let ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            assert_eq!(ids, vec![4, 1, 3, 2]);
        });
    }

    #[gpui_kit::test]
    async fn select_terminal_at_index_and_attention_jump_respect_sidebar_order_and_unfold(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        use oxide_core::ProjectSummary;
        use oxide_terminal_ui::status::TerminalStatus;

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        let model = cx.new(WorkspaceModel::new);
        cx.run_until_parked();

        model.update(cx, |m, cx| {
            m.projects = vec![ProjectSummary {
                id: 10,
                name: "oxide".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            // Initial tab 1 (None), then 2 (proj 10), 3 (proj 10), 4 (None)
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.open_terminal(None, cx);
            m.folded_projects.insert(10);

            // Sidebar order is [1, 2, 3, 4]; index 2 is tab 3 inside folded project 10.
            assert!(m.select_terminal_at_index(2, cx));
            assert_eq!(m.selected_tab_id, Some(3));
            assert!(!m.folded_projects.contains(&10));
            assert!(!m.select_terminal_at_index(8, cx));

            // Attention jump prioritizes NeedsInput -> Failed -> Done, cycling within tier.
            m.tabs[0].status = Some(TerminalStatus::Done); // tab 1
            m.tabs[1].status = Some(TerminalStatus::Failed); // tab 2
            m.tabs[2].status = Some(TerminalStatus::NeedsInput); // tab 3
            m.tabs[3].status = Some(TerminalStatus::NeedsInput); // tab 4
            m.folded_projects.insert(10);
            m.selected_tab_id = Some(1);

            assert!(m.select_next_attention_terminal(cx));
            assert_eq!(m.selected_tab_id, Some(3));
            assert!(!m.folded_projects.contains(&10));

            assert!(m.select_next_attention_terminal(cx));
            assert_eq!(m.selected_tab_id, Some(4));

            // Wraps around within NeedsInput tier.
            assert!(m.select_next_attention_terminal(cx));
            assert_eq!(m.selected_tab_id, Some(3));

            // Once NeedsInput clears, jumps to Failed, then Done.
            m.tabs[2].status = None;
            m.tabs[3].status = None;
            assert!(m.select_next_attention_terminal(cx));
            assert_eq!(m.selected_tab_id, Some(2));

            m.tabs[1].status = None;
            assert!(m.select_next_attention_terminal(cx));
            assert_eq!(m.selected_tab_id, Some(1));

            m.tabs[0].status = None;
            assert!(!m.select_next_attention_terminal(cx));
        });
    }

    #[gpui_kit::test]
    async fn files_snap_toggle_cycles_between_default_and_collapsed(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage.clone(), cx);
        });

        let model = cx.new(WorkspaceModel::new);
        cx.run_until_parked();

        model.update(cx, |m, cx| {
            // At the default fraction: the first double-click collapses the sheet.
            m.toggle_files_snap(cx);
            assert!(m.files_collapsed);

            // Collapsed: the next double-click restores the default.
            m.toggle_files_snap(cx);
            assert!(!m.files_collapsed);
            assert_eq!(m.files_fraction, None);
            assert_eq!(m.files_fraction(), DEFAULT_FILES_FRACTION);

            // Dragged to a custom fraction: the toggle restores the default instead of collapsing.
            m.set_files_fraction(Some(0.3), cx);
            assert!(!m.files_collapsed);
            m.toggle_files_snap(cx);
            assert!(!m.files_collapsed);
            assert_eq!(m.files_fraction, None);

            // Dragging while collapsed expands the sheet back out.
            m.toggle_files_snap(cx);
            assert!(m.files_collapsed);
            m.set_files_fraction(Some(0.4), cx);
            assert!(!m.files_collapsed);
            assert_eq!(m.files_fraction, Some(0.4));
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    async fn a_quit_prompt_that_never_opened_cancels_a_stale_update_restart(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });
        // After `init_app` configures the updater, an installed update lets a quit be an
        // update restart; a dirty file makes the quit flow ask before quitting.
        core.set_installed_update_for_test();
        core.set_editor_dirty("unsaved-file-1".into(), true);
        assert!(core.request_update_restart());

        let model = cx.new(WorkspaceModel::new);
        cx.run_until_parked();
        {
            // A window anchors the quit task, but the model was created outside any window, so
            // the modal open fails the way it does when the window is gone by the time it runs.
            let (_root, window) = cx.add_window_view(|_, _| gpui_kit::Empty);
            window.update(|win, cx| {
                model.update(cx, |m, cx| {
                    m.request_quit(win, cx);
                });
            });
            window.cx.run_until_parked();
        }

        assert!(
            !core.update_restart_requested_for_test(),
            "a quit prompt that failed to open must not leave a stale restart request"
        );
        model.read_with(cx, |m, _| {
            assert!(
                !m.quit_prompt_open,
                "the failed prompt clears the re-entrancy guard"
            );
        });
    }
}
