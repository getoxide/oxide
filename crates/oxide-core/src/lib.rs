//! Oxide Core: all application logic, with no dependency on the UI framework.
//! The GPUI App shell calls [`Core`] directly in-process; tests drive it headless.

mod branch;
mod clock;
mod db;
pub mod desktop_tools;
mod discovery;
mod error;
#[cfg(test)]
#[path = "../fixtures/gh/install.rs"]
mod fake_gh;
mod files;
mod git;
mod git_command;
mod github;
mod language_install;
mod language_pins;
mod language_server;
mod local_servers;
mod memory;
mod place;
mod private;
mod project_setup;
mod redact;
mod ssh_config;
mod ssh_hosts;
mod ssh_upload;
mod system;
mod terminal;
mod terminal_completion;
// Unit tests share the integration tests' OS helpers, which the platform-layer check exempts.
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod test_support;
mod updates;
/// `best_effort` and `SenderExt::tell`: the only way to discard a Result on purpose.
pub use oxide_platform::diag;
/// Poison-recovering lock acquisition: the only way to take a `Mutex` or `RwLock` (see `clippy.toml`).
pub use oxide_platform::sync::{LockExt, RwLockExt};
pub use terminal_completion::{TerminalCompletion, TerminalMatch};

pub use branch::{BranchChoice, GitOperation, TerminalBranch};
pub use clock::{Clock, ManualClock, SystemClock};
pub use db::MIGRATIONS;
pub use error::{Error, Result};
pub use files::{
    BinaryFileContent, BinaryFileRead, FileContent, FileEntry, FolderListing, FolderWatcher,
    MAX_MEDIA_BYTES,
};

/// Where a file selected in a Terminal's Files view should open in Code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalFileTarget {
    /// Inside a registered Project (with its project-relative path).
    Project { project_id: u32, path: String },
    /// Outside every registered Project, rooted at the Terminal's folder.
    Folder { root: String, path: String },
}
pub use git::FETCH_INTERVAL;
pub use github::{
    CheckState, GithubAccountStatus, GithubAvailability, GithubRepository, IssueCloseReason,
    IssueDetail, IssueEdit, IssueStatus, IssueSummary, IssueTemplateFile, IssuesState, LinkedIssue,
    MergeMethod, MergeState, NewPullRequest, PullRequest, PullRequestCandidates, PullRequestCheck,
    PullRequestDetail, PullRequestDraft, PullRequestEdit, PullRequestInput, PullRequestLabel,
    PullRequestListStatus, PullRequestPhase, PullRequestReviewer, ReactionContent, ReactionGroup,
    ReviewDecision, ReviewState, SignedImage, TimelineAction, TimelineClosed, TimelineComment,
    TimelineCommit, TimelineForcePush, TimelineItem, TimelineLabel, TimelineMerge, TimelinePerson,
    TimelineReference, TimelineRename, TimelineReview, pull_request_link,
};
pub use language_server::{LanguageServerConfig, LanguageServerSummary, LanguageTool};
pub use local_servers::{LocalProgram, LocalServers, TerminalPrograms, local_server_url};
pub use memory::{MemoryUsage, TerminalMemory};
pub use oxide_platform::{AvailableShell, ShellKind};
pub use oxide_platform::{ListeningPort, ProcessRow};
pub use place::TerminalPlace;
pub use ssh_hosts::{SshHost, SshHostDraft, SshKeyFile};
pub use ssh_upload::{
    SSH_VALUE_FLAGS, SshTransferRunner, SshUploadCancel, SshUploadItem, SshUploadProgress,
    SshUploadTarget, normalize_command_token, parse_ssh_upload_target, remote_upload_command,
    safe_remote_filename, strip_command_wrappers, tokenize_first_segment,
};
pub use system::{SleepAssertion, System, system_fonts};
pub use terminal::TerminalSummary;
pub use updates::{
    AvailableUpdate, BundleKind, CHECK_INTERVAL, DebugOverride, InstallChannel, InstallLocation,
    LastCheck, PRERELEASE_FEED, STABLE_FEED, STABLE_FEED_FALLBACK, UpdateError, UpdateOperation,
    UpdatePlan, UpdateState, feed_endpoints, feed_for, is_newer, resolve_prerelease_feed_url,
};

/// Validates an `http` or `https` link clicked in a Terminal (no whitespace, control characters,
/// or embedded credentials).
pub fn validate_terminal_url(url: &str) -> Result<&str> {
    github::terminal_url(url)
}

/// Default maximum size (in MiB) for SSH image paste and file drag-and-drop uploads.
pub const DEFAULT_SSH_UPLOAD_MAX_MB: u32 = 25;
/// Minimum allowed SSH upload size limit (in MiB).
pub const MIN_SSH_UPLOAD_MAX_MB: u32 = 1;
/// Maximum allowed SSH upload size limit (in MiB).
pub const MAX_SSH_UPLOAD_MAX_MB: u32 = 512;

fn default_ssh_upload_max_mb() -> u32 {
    DEFAULT_SSH_UPLOAD_MAX_MB
}

/// Persisted Terminal preferences (ADR-0016: shell is validated against the OS allowlist).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSettings {
    pub shell: ShellKind,
    pub load_user_config: bool,
    #[serde(default = "default_ssh_upload_max_mb")]
    pub ssh_upload_max_mb: u32,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            shell: ShellKind::Default,
            load_user_config: true,
            ssh_upload_max_mb: DEFAULT_SSH_UPLOAD_MAX_MB,
        }
    }
}

use oxide_platform::registry::ProcessRegistry;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use system::NoSystem;
use terminal::{TerminalSession, next_id};

const DB_FILE: &str = "oxide.db";
const PROCESSES_FILE: &str = "processes.json";

/// Explicit workspace trust state for a Project (ADR-0016).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectTrustState {
    Undecided,
    Restricted,
    Trusted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectSummary {
    pub id: u32,
    pub name: String,
    pub path: String,
    /// Left out of the New Terminal picker and groups no Terminal; stays hidden across rescans.
    pub hidden: bool,
    /// The folder no longer exists; the record and its data are kept.
    pub missing: bool,
    /// When one of its Terminals was last opened or selected (an ISO 8601 UTC time, which sorts
    /// as text); `None` while never used.
    pub last_used: Option<String>,
}

/// The columns [`parse_project_row`] reads, in order.
const PROJECT_COLUMNS: &str = "id, name, path, hidden, last_used_at";

type ProjectRow = (u32, String, String, bool, Option<String>);

fn parse_project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
}

fn build_project_summary((id, name, path, hidden, last_used): ProjectRow) -> ProjectSummary {
    ProjectSummary {
        id,
        name,
        missing: !Path::new(&path).exists(),
        path,
        hidden,
        last_used,
    }
}

pub struct Core {
    home: PathBuf,
    user_home: PathBuf,
    db: Mutex<Connection>,
    processes: Arc<ProcessRegistry>,
    terminals: Mutex<HashMap<u32, Arc<TerminalSession>>>,
    next_terminal_id: AtomicU32,
    /// The Projects that group Terminals, read again whenever a Project is added.
    known_projects: place::KnownProjects,
    /// Each Terminal and the Project it was in when that Project was marked acted upon, so a
    /// keystroke does not write the database again.
    acted_terminals: Mutex<HashSet<(u32, u32)>>,
    /// Background closes of terminals already taken out of Core, joined at shutdown so no
    /// shell outlives it.
    closing_terminals: Mutex<Vec<std::thread::JoinHandle<()>>>,
    language_servers: language_server::LanguageServers,
    dirty_editors: Mutex<HashSet<String>>,
    git: git::GitState,
    gh: Arc<github::Gh>,
    system: Mutex<Arc<dyn System>>,
    real_ssh_transfer_runner: Arc<ssh_upload::RealSshTransferRunner>,
    ssh_transfer_runner: Mutex<Arc<dyn SshTransferRunner>>,
    updates: updates::UpdateTracker,
}

impl Core {
    /// Opens Oxide's home directory (creating it if needed) and its database.
    pub fn open(home: impl Into<PathBuf>) -> Result<Self> {
        Self::open_home(home, None)
    }

    /// Like [`Core::open`], with project discovery and `~` paths relative to `user_home`
    /// instead of `$HOME`.
    pub fn open_with_user_home(
        home: impl Into<PathBuf>,
        user_home: impl Into<PathBuf>,
    ) -> Result<Self> {
        let mut core = Self::open(home)?;
        core.user_home = user_home.into();
        Ok(core)
    }

    pub fn open_with_migrations(home: impl Into<PathBuf>, migrations: &[&str]) -> Result<Self> {
        Self::open_home(home, Some(migrations))
    }

    /// `migrations` is `None` for the app's own schema, which also adopts databases written by
    /// older versions.
    fn open_home(home: impl Into<PathBuf>, migrations: Option<&[&str]>) -> Result<Self> {
        let home = home.into();
        private::prepare_home(&home).map_err(|source| Error::Io {
            path: home.clone(),
            source,
        })?;
        git_command::set_home(&home);
        let db_path = home.join(DB_FILE);
        let db = match migrations {
            Some(migrations) => db::open(&db_path, migrations)?,
            None => db::open_app(&db_path)?,
        };
        // A crashed run leaves its shell groups behind.
        let processes = Arc::new(ProcessRegistry::open(home.join(PROCESSES_FILE)));
        processes.reap_stale();
        // The pieces above created their own files (database sidecars, the process list):
        // make sure none of them is looser than the rest of the home.
        private::prepare_home(&home).map_err(|source| Error::Io {
            path: home.clone(),
            source,
        })?;
        // A schema without Projects (a test's own migrations) groups no Terminal; with the app's
        // own schema, failing to read the Projects fails the open.
        if migrations.is_none() {
            normalize_verbatim_project_paths(&db);
        }
        let rows = match migrations {
            None => known_project_rows(&db)?,
            Some(_) => known_project_rows(&db).unwrap_or_default(),
        };
        let known_projects = Arc::new(Mutex::new(Arc::new(known_projects(rows))));
        let real_ssh_transfer_runner = Arc::new(ssh_upload::RealSshTransferRunner::default());
        real_ssh_transfer_runner.set_control_dir(Some(home.join("ssh")));
        let ssh_transfer_runner: Arc<dyn SshTransferRunner> = real_ssh_transfer_runner.clone();
        Ok(Self {
            home,
            user_home: user_home_dir(),
            db: Mutex::new(db),
            processes,
            terminals: Mutex::new(HashMap::new()),
            next_terminal_id: AtomicU32::new(1),
            known_projects,
            acted_terminals: Mutex::new(HashSet::new()),
            closing_terminals: Mutex::new(Vec::new()),
            language_servers: language_server::LanguageServers::default(),
            dirty_editors: Mutex::new(HashSet::new()),
            git: git::GitState::default(),
            gh: Arc::new(github::Gh::default()),
            system: Mutex::new(Arc::new(NoSystem)),
            real_ssh_transfer_runner,
            ssh_transfer_runner: Mutex::new(ssh_transfer_runner),
            updates: updates::UpdateTracker::new(),
        })
    }

    /// Ends every shell and language server, escalating SIGTERM to SIGKILL, and returns once
    /// their processes are gone. Safe to call more than once; also runs when Core is dropped.
    pub fn shutdown(&self) {
        self.language_servers.shutdown();
        self.close_all_terminals();
        let closing: Vec<_> = self.closing_terminals.lock_recover().drain(..).collect();
        for handle in closing {
            diag::best_effort(
                "join terminal close",
                handle.join().map_err(|_| "the closing thread panicked"),
            );
        }
    }

    /// Ends every terminal of every Project and returns once their shells are gone. Each
    /// terminal's output stream ends with it.
    pub fn close_all_terminals(&self) {
        close_sessions(&self.take_all_terminals());
    }

    /// Takes every terminal out of Core at once, so none can be written to or listed, and ends
    /// their shells on a background thread: a shell that ignores the hangup takes up to its
    /// grace period to end, and the caller may be the UI thread. For when nothing shows the
    /// terminals anymore, such as a window whose page reloaded: they would otherwise run on
    /// unseen. A terminal started afterwards is not affected. Shutdown waits for the closes.
    pub fn close_all_terminals_in_background(&self) {
        let sessions = self.take_all_terminals();
        if sessions.is_empty() {
            return;
        }
        let handle = std::thread::spawn(move || close_sessions(&sessions));
        let mut closing = self.closing_terminals.lock_recover();
        closing.retain(|handle| !handle.is_finished());
        closing.push(handle);
    }

    fn take_all_terminals(&self) -> Vec<Arc<TerminalSession>> {
        let taken: Vec<_> = self.terminals.lock_recover().drain().collect();
        self.acted_terminals.lock_recover().clear();
        taken.into_iter().map(|(_, session)| session).collect()
    }

    /// Installs the operating-system side of Core: opening links and revealing folders.
    pub fn set_system(&self, system: Arc<dyn System>) {
        *self.system.lock_recover() = system;
    }

    /// Replaces the SSH file transfer runner (used by tests to inject a deterministic runner).
    pub fn set_ssh_transfer_runner(&self, runner: Arc<dyn SshTransferRunner>) {
        *self.ssh_transfer_runner.lock_recover() = runner;
    }

    /// Replaces the directories `ssh` is looked up in for real SSH file uploads (default: the
    /// process `PATH` plus platform fallback). Tests put a fake `ssh` alone on it without
    /// mutating the process environment.
    pub fn set_ssh_search_path(&self, dirs: Option<Vec<PathBuf>>) {
        self.real_ssh_transfer_runner.set_search_path(dirs);
    }

    /// Streams local files over `ssh` stdin into a private per-user remote directory, enforcing
    /// the configured `TerminalSettings::ssh_upload_max_mb` limit and cleaning up temp files.
    pub fn upload_ssh_files(
        &self,
        ssh_command: &str,
        items: &[SshUploadItem],
        cancel: &SshUploadCancel,
        mut on_progress: impl FnMut(SshUploadProgress),
    ) -> Result<Vec<String>> {
        let _cleanup = ssh_upload::TempFileCleanupGuard(items);
        let max_mb = self.terminal_settings()?.ssh_upload_max_mb;
        let max_bytes = u64::from(max_mb) * 1024 * 1024;
        let runner = Arc::clone(&self.ssh_transfer_runner.lock_recover());
        runner.upload_files(ssh_command, items, max_bytes, cancel, &mut on_progress)
    }

    /// Tells Core where the install sits; outside the Applications folders (macOS) no install may start.
    pub fn set_update_install_location(&self, location: InstallLocation) {
        self.updates.set_install_location(location);
    }

    /// Tells Core how this install updates (ADR-0021) and which version is running.
    pub fn configure_updates(&self, channel: InstallChannel, current_version: &str) {
        self.updates.configure(channel, current_version);
    }

    /// What the window shows about updates.
    pub fn update_state(&self) -> UpdateState {
        self.updates.snapshot()
    }

    /// Records a check that reached the feed; `found` is the version it offers, if any.
    /// Returns the new state when it changed, for the shell to push to the window.
    pub fn record_update_check(&self, found: Option<&str>, now_unix: i64) -> Option<UpdateState> {
        self.updates.record_check(found, now_unix)
    }

    /// Starts a check (one operation at a time with installs); the new state shows "checking".
    pub fn begin_update_check(&self) -> std::result::Result<UpdateState, UpdateError> {
        self.updates.begin_check()
    }

    /// A check failed (no network, bad answer): recorded with its time, never shown in the window.
    pub fn record_update_check_failure(&self, now_unix: i64) -> UpdateState {
        self.updates.record_check_failure(now_unix)
    }

    /// Starts downloading the available update (one operation at a time): its version and the new state.
    pub fn begin_update_install(&self) -> std::result::Result<(String, UpdateState), UpdateError> {
        self.updates.begin_install()
    }

    /// Download progress, for the shell to push; `None` when no download is running.
    pub fn record_update_progress(
        &self,
        downloaded: u64,
        total: Option<u64>,
    ) -> Option<UpdateState> {
        self.updates.record_progress(downloaded, total)
    }

    /// The download passed its signature check; the package is being installed or staged.
    pub fn begin_update_installing(&self) -> Option<UpdateState> {
        self.updates.begin_installing()
    }

    /// The update is installed (`staged`: kept for the quit, Windows) and waits for a restart.
    pub fn finish_update_install(&self, staged: bool) -> UpdateState {
        self.updates.finish_install(staged)
    }

    /// A download, verification or install failed: the installed Oxide keeps running and the
    /// update is offered again.
    pub fn fail_update_install(&self, reason: &str) -> UpdateState {
        // The plugin's errors can quote a URL; nothing leaves Core with its credentials (ADR-0016).
        self.updates
            .fail_install(&redact::redact_url_credentials(reason))
    }

    /// Whether quitting must now run the staged installer (Windows, after the update's automatic restart or "Restart to apply").
    pub fn staged_update_due_at_quit(&self) -> bool {
        self.updates.staged_install_due_at_quit()
    }

    /// "Restart now": remembers that the quit about to be confirmed restarts Oxide. False before an install.
    pub fn request_update_restart(&self) -> bool {
        self.updates.request_restart()
    }

    /// Whether the quit being confirmed is an update restart; clears the request.
    pub fn take_update_restart_request(&self) -> bool {
        self.updates.take_restart_request()
    }

    /// Whether the exit now under way is a confirmed update restart, so the Windows installer relaunches Oxide.
    pub fn update_exit_restarts(&self) -> bool {
        self.updates.exit_restarts()
    }

    /// The user cancelled the quit prompt: a later quit is a plain quit.
    pub fn cancel_update_restart_request(&self) {
        self.updates.cancel_restart_request();
    }

    fn system(&self) -> Arc<dyn System> {
        Arc::clone(&self.system.lock_recover())
    }

    /// Whether this computer can be kept from sleeping.
    pub fn can_prevent_idle_sleep(&self) -> bool {
        self.system().can_prevent_idle_sleep()
    }

    /// Keeps the computer from sleeping on idle until what it returns is dropped.
    pub fn prevent_idle_sleep(&self) -> std::io::Result<SleepAssertion> {
        self.system().prevent_idle_sleep()
    }

    /// Ends every shell, then returns.
    pub fn quit(&self) {
        self.shutdown();
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn user_home(&self) -> &Path {
        &self.user_home
    }

    /// Shows the Project's folder in Finder.
    pub fn reveal_in_finder(&self, project_id: u32) -> Result<()> {
        let path = self.checkout_path(project_id)?;
        self.system()
            .reveal_in_finder(dunce::simplified(Path::new(&path)));
        Ok(())
    }

    /// Supported shells installed on this OS (ADR-0016 allowlist).
    pub fn available_shells(&self) -> Vec<AvailableShell> {
        oxide_platform::terminal::available_shells()
    }

    /// Persisted Terminal shell and user-config loading preferences.
    pub fn terminal_settings(&self) -> Result<TerminalSettings> {
        use rusqlite::OptionalExtension as _;
        let db = self.db.lock_recover();
        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM app_state WHERE key = 'terminal_settings'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = stored else {
            return Ok(TerminalSettings::default());
        };
        let mut settings = serde_json::from_str::<TerminalSettings>(&raw)
            .unwrap_or_else(|_| TerminalSettings::default());
        if !(MIN_SSH_UPLOAD_MAX_MB..=MAX_SSH_UPLOAD_MAX_MB).contains(&settings.ssh_upload_max_mb) {
            settings.ssh_upload_max_mb = DEFAULT_SSH_UPLOAD_MAX_MB;
        }
        if oxide_platform::terminal::is_shell_supported(settings.shell) {
            Ok(settings)
        } else {
            Ok(TerminalSettings::default())
        }
    }

    /// Default folders scanned for Git repositories (the user's home folder).
    pub fn default_project_scan_roots(&self) -> Vec<String> {
        discovery::default_roots(&self.user_home)
            .into_iter()
            .map(|p| dunce::simplified(&p).to_string_lossy().into_owned())
            .collect()
    }

    /// Folders scanned by [`Core::rescan_projects`]. Defaults to the user's home folder when
    /// no custom roots have been saved.
    pub fn project_scan_roots(&self) -> Result<Vec<String>> {
        use rusqlite::OptionalExtension as _;
        let db = self.db.lock_recover();
        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM app_state WHERE key = 'project_scan_roots'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = stored else {
            return Ok(self.default_project_scan_roots());
        };
        Ok(serde_json::from_str::<Vec<String>>(&raw)
            .unwrap_or_else(|_| self.default_project_scan_roots()))
    }

    /// Validates, deduplicates, and persists the folders scanned by [`Core::rescan_projects`].
    pub fn set_project_scan_roots(&self, roots: Vec<String>) -> Result<Vec<String>> {
        let mut normalized = Vec::with_capacity(roots.len());
        for root in roots {
            let trimmed = root.trim();
            if trimmed.is_empty() {
                continue;
            }
            let owned = trimmed.to_string();
            if !normalized.contains(&owned) {
                normalized.push(owned);
            }
        }
        let encoded = serde_json::to_string(&normalized).map_err(|error| Error::Io {
            path: self.home.clone(),
            source: std::io::Error::other(format!("encode project scan roots: {error}")),
        })?;
        let db = self.db.lock_recover();
        db.execute(
            "INSERT INTO app_state (key, value) VALUES ('project_scan_roots', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [encoded],
        )?;
        Ok(normalized)
    }

    /// Validates and persists Terminal shell settings in `app_state`.
    pub fn set_terminal_settings(&self, settings: TerminalSettings) -> Result<TerminalSettings> {
        if !oxide_platform::terminal::is_shell_supported(settings.shell) {
            return Err(Error::Terminal(format!(
                "Shell {:?} is not supported or not installed on this OS.",
                settings.shell
            )));
        }
        if !(MIN_SSH_UPLOAD_MAX_MB..=MAX_SSH_UPLOAD_MAX_MB).contains(&settings.ssh_upload_max_mb) {
            return Err(Error::Terminal(format!(
                "SSH upload limit must be between {MIN_SSH_UPLOAD_MAX_MB} and {MAX_SSH_UPLOAD_MAX_MB} MiB."
            )));
        }
        let encoded = serde_json::to_string(&settings)
            .map_err(|error| Error::Terminal(format!("encode terminal settings: {error}")))?;
        let db = self.db.lock_recover();
        db.execute(
            "INSERT INTO app_state (key, value) VALUES ('terminal_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [encoded],
        )?;
        Ok(settings)
    }

    /// Starts a shell with Command blocks in the Project's folder, or in the user's home folder
    /// when `project_id` is `None`; an unknown Project id fails. Starts a process. Core owns the
    /// PTY process until it is explicitly closed, every terminal is closed or Core shuts down.
    pub fn start_block_terminal(&self, project_id: Option<u32>) -> Result<TerminalSummary> {
        let settings = self.terminal_settings()?;
        let cwd = match project_id {
            Some(project_id) => PathBuf::from(self.checkout_path(project_id)?),
            None => self.user_home.clone(),
        };
        // Marked before the shell starts: a failure afterwards would leave a shell nobody owns.
        if let Some(project_id) = project_id {
            self.mark_project_used(project_id)?;
        }
        let id = next_id(&self.next_terminal_id);
        let session = Arc::new(TerminalSession::start(
            id,
            &self.home,
            &cwd,
            Arc::clone(&self.processes),
            Arc::clone(&self.known_projects),
            settings.shell,
            settings.load_user_config,
        )?);
        let summary = session.summary.clone();
        self.terminals.lock_recover().insert(id, session);
        Ok(summary)
    }

    /// Where the Terminal is now: its folder, its Project and, outside every Project, the Git
    /// repository it is in.
    pub fn terminal_place(&self, terminal_id: u32) -> Result<TerminalPlace> {
        Ok(self.terminal(terminal_id)?.place.current())
    }

    /// The Terminal's place now, then each time it changes, until the Terminal ends.
    pub fn subscribe_terminal_place(
        &self,
        terminal_id: u32,
    ) -> Result<crossbeam_channel::Receiver<TerminalPlace>> {
        Ok(self.terminal(terminal_id)?.place.subscribe())
    }

    /// The Terminal's branch now, then each time it changes, until the Terminal ends; `None`
    /// while it is outside every Git repository. Reading it starts `git` (read-only).
    pub fn subscribe_terminal_branch(
        &self,
        terminal_id: u32,
    ) -> Result<crossbeam_channel::Receiver<Option<TerminalBranch>>> {
        Ok(self.terminal(terminal_id)?.branch.subscribe())
    }

    /// Asks `origin` whether the Terminal's branch or the default branch moved, and fetches when
    /// one did; the Terminal's branch then follows by itself. Starts `git` and contacts the
    /// network, and only for a Terminal at the checkout of a Project the user has acted in, since
    /// a folder's own configuration may name what a fetch runs, at most once per
    /// [`git::REMOTE_CHECK_INTERVAL`] per checkout. Returns whether it fetched.
    pub fn check_terminal_branch_remote(&self, terminal_id: u32) -> Result<bool> {
        self.check_terminal_branch_remote_at(terminal_id, std::time::Instant::now())
    }

    /// Like [`Core::check_terminal_branch_remote`], with the current time injected.
    pub fn check_terminal_branch_remote_at(
        &self,
        terminal_id: u32,
        now: std::time::Instant,
    ) -> Result<bool> {
        let session = self.terminal(terminal_id)?;
        let Some(project_id) = session.place.current().project_id else {
            return Ok(false);
        };
        if !self.project_acted_upon(project_id)? {
            return Ok(false);
        }
        let checkout = self.main_checkout(project_id)?;
        let (Some(root), Some(branch)) = (session.branch.root(), session.branch.current()) else {
            return Ok(false);
        };
        if !branch::same_folder(&root, &checkout) || !self.git.claim_remote_check(&checkout, now) {
            return Ok(false);
        }
        let tracked = branch
            .upstream
            .as_deref()
            .and_then(|upstream| upstream.strip_prefix("origin/"));
        let mut names: Vec<&str> = tracked.into_iter().collect();
        if let Some(default) = branch.default_branch.as_deref()
            && !names.contains(&default)
        {
            names.push(default);
        }
        if !branch::remote_moved(&checkout, &names) {
            return Ok(false);
        }
        let fetched = self.git.fetch(&checkout, now)?;
        session.branch.refresh();
        Ok(fetched)
    }

    /// The branches the repository a Terminal is in can switch to, each with how it stands
    /// against its upstream: local ones, most recently committed first, then those only `origin`
    /// has. Starts `git` (read-only); fails for an
    /// unknown Terminal or one outside every repository.
    pub fn terminal_branches(&self, terminal_id: u32) -> Result<Vec<BranchChoice>> {
        let root = self.terminal_repository(terminal_id)?;
        branch::switchable(&root)
    }

    /// Checks out `name` in the repository a Terminal is in, as `git switch` would: a local
    /// branch, or one only `origin` has, which becomes a local branch tracking it. Starts `git`
    /// with the user's hooks and counts as acting in the Terminal's Project. Fails for an unknown
    /// Terminal, one outside every repository, while a Command block runs in it (the switch would
    /// change files under it), for an invalid name, a name no branch has, and whatever Git refuses
    /// (changes a checkout would overwrite).
    pub fn switch_terminal_branch(&self, terminal_id: u32, name: &str) -> Result<()> {
        let root = self.terminal_repository(terminal_id)?;
        let session = self.terminal(terminal_id)?;
        if session.runs_block() {
            return Err(Error::Git(
                "A command is running in this Terminal. Switch branch once it ends.".into(),
            ));
        }
        if let Some(project_id) = session.place.current().project_id {
            self.mark_project_acted_upon(project_id)?;
        }
        let result = self.git.mutate(&root, || branch::switch(&root, name));
        session.branch.refresh();
        result
    }

    /// The root of the repository a Terminal is in, as of its last look.
    fn terminal_repository(&self, terminal_id: u32) -> Result<PathBuf> {
        self.terminal(terminal_id)?
            .branch
            .root()
            .ok_or_else(|| Error::Git("This Terminal is not in a Git repository.".into()))
    }

    /// Registers the Git repository a projectless Terminal is in as a Project (showing it again
    /// if it was hidden); the Terminal joins it at once. Fails for an unknown Terminal or one
    /// that is in a Project or in no repository.
    pub fn add_terminal_project(&self, terminal_id: u32) -> Result<ProjectSummary> {
        let place = self.terminal_place(terminal_id)?;
        let Some(repository) = place.repository else {
            return Err(Error::Terminal(format!(
                "terminal {terminal_id} is not in a Git repository outside the Projects"
            )));
        };
        self.add_project(&repository)
    }

    /// Reads the Projects that group Terminals again and works out every Terminal's place.
    fn refresh_places(&self) -> Result<()> {
        // Read under the database lock; the folders are resolved after it is released.
        let rows = known_project_rows(&self.db.lock_recover())?;
        *self.known_projects.lock_recover() = Arc::new(known_projects(rows));
        let sessions: Vec<_> = self.terminals.lock_recover().values().cloned().collect();
        for session in sessions {
            session.place.refresh();
        }
        Ok(())
    }

    /// Runs a command that changes the Project's files, serialized per checkout.
    pub fn checkout_path(&self, project_id: u32) -> Result<String> {
        let db = self.db.lock_recover();
        Ok(db.query_row(
            "SELECT path FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?)
    }

    /// Title, body and base prefilled for a new pull request from `head`, or from the head
    /// the form starts with when `None`, plus the local branches it can be opened from.
    /// `head` is validated as an existing local branch that is not a main one. Starts `git`.
    pub fn pull_request_draft(
        &self,
        project_id: u32,
        head: Option<&str>,
    ) -> Result<PullRequestDraft> {
        let cwd = self.main_checkout(project_id)?;
        github::pull_request_draft(&self.gh, &cwd, head)
    }

    /// How many commits the Project's local branch `head` has beyond `base`, from local Git
    /// only; `None` when `base` is unknown locally. Both are validated as branch names and
    /// `head` must exist locally. Starts `git`.
    pub fn pull_request_commits_beyond(
        &self,
        project_id: u32,
        head: &str,
        base: &str,
    ) -> Result<Option<u32>> {
        github::pull_request_commits_beyond(&self.main_checkout(project_id)?, head, base)
    }

    /// Pushes the chosen head branch of the Project's folder if needed, without checking it
    /// out, then opens a pull request for it.
    pub fn create_pull_request(
        &self,
        project_id: u32,
        input: &PullRequestInput,
    ) -> Result<PullRequest> {
        let cwd = self.main_checkout(project_id)?;
        self.git
            .mutate(&cwd, || github::create_pull_request(&self.gh, &cwd, input))
    }

    /// The resident memory of Oxide and everything under it, split by running Terminal
    /// (ADR-0034). Reads the process table (`ps` on macOS), so call it off the UI thread.
    pub fn memory_usage(&self) -> Result<MemoryUsage> {
        let shells = self.running_shells();
        let table = self.process_table()?;
        Ok(memory::attribute(&table, std::process::id(), &shells))
    }

    /// What the Footer shows, from one reading of the process table and of the listening ports
    /// (ADR-0034): the memory, and the local servers unless the ports could not be read. Reads
    /// `ps` and `lsof` on macOS, so call it off the UI thread.
    pub fn footer_reading(&self) -> Result<(MemoryUsage, Option<LocalServers>)> {
        let shells = self.running_shells();
        let ports = self.system().listening_ports();
        let table = self.process_table()?;
        let own = std::process::id();
        let memory = memory::attribute(&table, own, &shells);
        let servers = match ports {
            Ok(ports) => Some(local_servers::collect(&table, &ports, own, &shells)),
            Err(error) => {
                diag::best_effort::<(), _>("read the listening ports", Err(error));
                None
            }
        };
        Ok((memory, servers))
    }

    /// Every program running in a Terminal with the ports it listens on, and the listening programs
    /// started outside Oxide (ADR-0034). Reads the process table and the listening ports (`ps` and
    /// `lsof` on macOS), so call it off the UI thread.
    pub fn local_servers(&self) -> Result<LocalServers> {
        let shells = self.running_shells();
        let ports = self
            .system()
            .listening_ports()
            .map_err(|error| Error::Terminal(format!("cannot read the ports: {error}")))?;
        let table = self.process_table()?;
        Ok(local_servers::collect(
            &table,
            &ports,
            std::process::id(),
            &shells,
        ))
    }

    /// Stops the program `pid` running in the Terminal `terminal_id` as Ctrl+C would (ADR-0034);
    /// the Terminal's shell stays. The process table is read again here, and nothing is signalled
    /// unless the pid belongs to that Terminal and is not its shell. Call it off the UI thread.
    pub fn stop_program(&self, terminal_id: u32, pid: u32) -> Result<()> {
        let shell = self
            .running_shells()
            .into_iter()
            .find(|&(id, _)| id == terminal_id);
        let Some((_, shell_pid)) = shell else {
            return Err(Error::Terminal("the Terminal is not running".into()));
        };
        let table = self.process_table()?;
        let Some(program) = local_servers::program_of(&table, pid, std::process::id(), shell_pid)
        else {
            return Err(Error::Terminal(
                "the program no longer runs in this Terminal".into(),
            ));
        };
        self.system()
            .interrupt_program(program.pid, program.group, shell_pid)
            .map_err(|error| Error::Terminal(format!("cannot stop the program: {error}")))
    }

    /// Opens a local server, `http://localhost:PORT`, in the system browser.
    pub fn open_local_server(&self, port: u16) {
        self.system().open_url(&local_server_url(port));
    }

    /// Each running Terminal as (Terminal id, shell pid).
    fn running_shells(&self) -> Vec<(u32, u32)> {
        self.terminals
            .lock_recover()
            .iter()
            .filter(|(_, session)| !session.output_ended())
            .map(|(&id, session)| (id, session.summary.pid))
            .collect()
    }

    fn process_table(&self) -> Result<Vec<ProcessRow>> {
        self.system()
            .process_table()
            .map_err(|error| Error::Terminal(format!("cannot read the processes: {error}")))
    }

    /// The programs still running in the Terminals `terminal_ids` besides their shells, sorted and
    /// without duplicates (unknown and ended Terminals add none), so the app can ask before
    /// closing them ends those programs. Reads the process table once (`ps` on Unix), so call it
    /// off the UI thread.
    pub fn terminal_running_programs(&self, terminal_ids: &[u32]) -> Vec<String> {
        let shells: Vec<u32> = terminal_ids
            .iter()
            .filter_map(|&id| self.terminal(id).ok())
            .filter(|session| !session.output_ended())
            .map(|session| session.summary.pid)
            .collect();
        if shells.is_empty() {
            return Vec::new();
        }
        oxide_platform::terminal::running_programs(&shells)
    }

    pub fn close_terminal(&self, terminal_id: u32) -> Result<()> {
        let session = self
            .terminals
            .lock_recover()
            .remove(&terminal_id)
            .ok_or_else(|| Error::Terminal(format!("unknown terminal {terminal_id}")))?;
        self.acted_terminals
            .lock_recover()
            .retain(|(terminal, _)| *terminal != terminal_id);
        session.close();
        Ok(())
    }

    /// Merges a pull request with one of the methods its repository allows,
    /// optionally deleting the branch. With `auto`, GitHub merges it later,
    /// once the checks pass.
    pub fn merge_pull_request(
        &self,
        project_id: u32,
        number: u32,
        method: MergeMethod,
        delete_branch: bool,
        auto: bool,
    ) -> Result<()> {
        let cwd = self.main_checkout(project_id)?;
        self.git.mutate(&cwd, || {
            github::merge_pull_request(&self.gh, &cwd, number, method, delete_branch, auto)
        })
    }

    /// Disables auto-merge on a pull request.
    pub fn disable_pull_request_auto_merge(&self, project_id: u32, number: u32) -> Result<()> {
        let cwd = self.main_checkout(project_id)?;
        github::disable_auto_merge(&self.gh, &cwd, number)
    }

    /// All Projects known to Oxide, hidden and missing ones included, most
    /// recently added first.
    pub fn list_projects(&self) -> Result<Vec<ProjectSummary>> {
        let rows: Vec<ProjectRow> = {
            let db = self.db.lock_recover();
            let mut stmt = db.prepare(&format!(
                "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY id DESC"
            ))?;
            let rows = stmt.query_map([], parse_project_row)?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        Ok(rows.into_iter().map(build_project_summary).collect())
    }

    /// Scans configured folders (defaulting to the user home) for Git repositories, records new
    /// ones as Projects (keyed by canonical path) and returns all Projects.
    /// Existing records, hidden or missing, are left untouched.
    pub fn rescan_projects(&self) -> Result<Vec<ProjectSummary>> {
        let roots: Vec<PathBuf> = self
            .project_scan_roots()?
            .into_iter()
            .map(|r| self.expand_home(r.trim()))
            .collect();
        let found = discovery::find_repositories(&roots);
        {
            let db = self.db.lock_recover();
            let tx = db::write_transaction(&db)?;
            for path in &found {
                let simplified = dunce::simplified(path);
                let name = simplified
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| simplified.to_string_lossy().into_owned());
                tx.execute(
                    "INSERT OR IGNORE INTO projects (name, path) VALUES (?1, ?2)",
                    (name, simplified.to_string_lossy()),
                )?;
            }
            tx.commit()?;
        }
        self.refresh_places()?;
        self.list_projects()
    }

    /// Registers a folder discovered automatically (e.g. from a Terminal's working directory)
    /// without unhiding it if the user previously hid it, then refreshes Terminal places.
    pub fn discover_project(&self, path: &str) -> Result<Vec<ProjectSummary>> {
        let expanded = self.expand_home(path.trim());
        let canonical = expanded.canonicalize().map_err(|source| Error::Io {
            path: expanded.clone(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(Error::InvalidPath(format!(
                "{} is not a folder",
                canonical.display()
            )));
        }
        let simplified = dunce::simplified(&canonical);
        let name = simplified
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| simplified.to_string_lossy().into_owned());
        {
            let db = self.db.lock_recover();
            db.execute(
                "INSERT OR IGNORE INTO projects (name, path) VALUES (?1, ?2)",
                (name, simplified.to_string_lossy()),
            )?;
        }
        self.refresh_places()?;
        self.list_projects()
    }

    /// Registers an existing folder as a Project (showing it again if it was hidden).
    /// Opening the same folder twice yields the same Project.
    pub fn add_project(&self, path: &str) -> Result<ProjectSummary> {
        let expanded = self.expand_home(path.trim());
        let canonical = expanded.canonicalize().map_err(|source| Error::Io {
            path: expanded.clone(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(Error::InvalidPath(format!(
                "{} is not a folder",
                canonical.display()
            )));
        }
        let simplified = dunce::simplified(&canonical);
        let name = simplified
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| simplified.to_string_lossy().into_owned());
        let path = simplified.to_string_lossy();
        let id = {
            let db = self.db.lock_recover();
            db.execute(
                "INSERT OR IGNORE INTO projects (name, path) VALUES (?1, ?2)",
                (&name, &path),
            )?;
            db.execute("UPDATE projects SET hidden = 0 WHERE path = ?1", [&path])?;
            db.query_row("SELECT id FROM projects WHERE path = ?1", [&path], |r| {
                r.get::<_, u32>(0)
            })?
        };
        self.refresh_places()?;
        self.project(id)
    }

    /// Creates `parent/name` with `git init` and registers it as a Project.
    /// Newly created empty folders start trusted.
    pub fn create_project(&self, parent: &str, name: &str) -> Result<ProjectSummary> {
        let dest = project_setup::create(&self.expand_home(parent.trim()), name)?;
        let project = self.add_created_project(&dest)?;
        self.set_project_trusted(project.id, true)?;
        Ok(project)
    }

    /// Clones a Git URL into `parent/<repository name>` and registers it as a Project.
    pub fn clone_project(&self, url: &str, parent: &str) -> Result<ProjectSummary> {
        let dest = project_setup::clone_url(&self.expand_home(parent.trim()), url)?;
        self.add_created_project(&dest)
    }

    /// The user's GitHub repositories matching `query`, found through `gh`.
    pub fn search_github_repositories(&self, query: &str) -> Result<Vec<GithubRepository>> {
        github::search_repositories(&self.gh, &self.home, query)
    }

    /// Clones one of the user's GitHub repositories (`owner/name`) into `parent/name`
    /// through `gh` and registers it as a Project.
    pub fn clone_github_repository(
        &self,
        name_with_owner: &str,
        parent: &str,
    ) -> Result<ProjectSummary> {
        let dest =
            project_setup::github_clone_target(&self.expand_home(parent.trim()), name_with_owner)?;
        github::clone_repository(&self.gh, name_with_owner, &dest)?;
        self.add_created_project(&dest)
    }

    /// Registers a folder Oxide itself created or cloned: the user chose its content, so it
    /// counts as acted upon from the start.
    fn add_created_project(&self, dest: &Path) -> Result<ProjectSummary> {
        let project = self.add_project(&dest.to_string_lossy())?;
        self.mark_project_acted_upon(project.id)?;
        Ok(project)
    }

    /// Records that one of the Project's Terminals was opened or selected just now, which moves
    /// it to the top of the New Terminal picker. Fails for an unknown Project id.
    pub fn mark_project_used(&self, project_id: u32) -> Result<ProjectSummary> {
        let changed = {
            let db = self.db.lock_recover();
            db.execute(
                "UPDATE projects SET last_used_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE id = ?1",
                [project_id],
            )?
        };
        if changed == 0 {
            // Like every other lookup of an unknown Project id.
            return Err(rusqlite::Error::QueryReturnedNoRows.into());
        }
        self.project(project_id)
    }

    /// The Project the version that kept Terminals per Project last had selected, if it still
    /// exists; read once, when that version's saved session is converted. Only the Project of
    /// the stored pair is read; a value Oxide never wrote reads as none.
    pub fn previous_selection(&self) -> Result<Option<u32>> {
        use rusqlite::OptionalExtension as _;
        let db = self.db.lock_recover();
        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM app_state WHERE key = 'selection'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some((project_id, _)) =
            stored.and_then(|value| serde_json::from_str::<(u32, Option<u32>)>(&value).ok())
        else {
            return Ok(None);
        };
        let known: Option<u32> = db
            .query_row("SELECT id FROM projects WHERE id = ?1", [project_id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(known)
    }

    /// Records that the user did something in the Project (a prompt, a terminal command, Pull or
    /// Push), which lets Oxide fetch its remote on its own from then on.
    pub fn mark_project_acted_upon(&self, project_id: u32) -> Result<()> {
        let db = self.db.lock_recover();
        db.execute(
            "UPDATE projects SET acted_upon = 1 WHERE id = ?1 AND acted_upon = 0",
            [project_id],
        )?;
        Ok(())
    }

    /// Whether the user has acted in the Project, so that automatic fetch is on.
    pub fn project_acted_upon(&self, project_id: u32) -> Result<bool> {
        let db = self.db.lock_recover();
        Ok(db.query_row(
            "SELECT acted_upon FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?)
    }

    /// Explicit workspace trust state for language servers on this Project.
    pub fn project_trust_state(&self, project_id: u32) -> Result<ProjectTrustState> {
        let db = self.db.lock_recover();
        let trusted: Option<i64> = db.query_row(
            "SELECT trusted FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?;
        Ok(match trusted {
            Some(1) => ProjectTrustState::Trusted,
            Some(0) => ProjectTrustState::Restricted,
            _ => ProjectTrustState::Undecided,
        })
    }

    /// Whether the Project has been explicitly trusted by the user.
    pub fn project_trusted(&self, project_id: u32) -> Result<bool> {
        Ok(self.project_trust_state(project_id)? == ProjectTrustState::Trusted)
    }

    /// Persists the user's explicit workspace trust decision for the Project.
    pub fn set_project_trusted(&self, project_id: u32, trusted: bool) -> Result<ProjectTrustState> {
        let value: i64 = i64::from(trusted);
        let changed = {
            let db = self.db.lock_recover();
            db.execute(
                "UPDATE projects SET trusted = ?2 WHERE id = ?1",
                rusqlite::params![project_id, value],
            )?
        };
        if changed == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows.into());
        }
        Ok(if trusted {
            ProjectTrustState::Trusted
        } else {
            ProjectTrustState::Restricted
        })
    }

    fn project(&self, id: u32) -> Result<ProjectSummary> {
        let row = {
            let db = self.db.lock_recover();
            db.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                [id],
                parse_project_row,
            )?
        };
        Ok(build_project_summary(row))
    }

    /// The children of one directory of the Project's folder (`""` is the
    /// root), without `.git`; gitignored entries are listed.
    pub fn list_dir(&self, project_id: u32, path: &str) -> Result<Vec<FileEntry>> {
        files::list_dir(Path::new(&self.checkout_path(project_id)?), path)
    }

    /// The children of one directory of the Terminal's folder (`""` is the folder itself),
    /// without `.git`; gitignored entries are listed. `path` is resolved inside the folder and
    /// may not leave it.
    pub fn list_terminal_dir(&self, terminal_id: u32, path: &str) -> Result<FolderListing> {
        let folder = self.terminal(terminal_id)?.live_cwd();
        let entries = files::list_dir(Path::new(&folder), path)?;
        Ok(FolderListing { folder, entries })
    }

    /// Creates an empty file in the Terminal's folder. Writes outside a checkout: the folder is
    /// wherever the user took the shell. `path` is resolved inside the folder and may not leave
    /// it; `expected_folder` is the folder the caller showed, and a shell that has moved since
    /// refuses the write instead of creating the file somewhere the user did not see.
    pub fn create_terminal_file(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        path: &str,
    ) -> Result<()> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        files::create_file(Path::new(&folder), path)
    }

    /// Creates a directory inside the Terminal's folder, refusing paths that leave it or stale folders.
    pub fn create_terminal_dir(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        path: &str,
    ) -> Result<()> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        files::create_dir(Path::new(&folder), path)
    }

    /// Renames an entry inside the Terminal's folder, refusing paths that leave it or stale folders.
    pub fn rename_terminal_entry(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        from: &str,
        to: &str,
    ) -> Result<()> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        files::rename_entry(Path::new(&folder), from, to)
    }

    /// Deletes a file or directory inside the Terminal's folder, refusing paths that leave it or stale folders.
    pub fn delete_terminal_entry(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        path: &str,
    ) -> Result<()> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        files::delete_entry(Path::new(&folder), path)
    }

    /// Watches the Terminal's folder and the given folders inside it (`""` is the folder
    /// itself), each without its subfolders, so the Files list can follow the disk. A shell that
    /// has moved away from `expected_folder` refuses, like `create_terminal_file`.
    pub fn watch_terminal_folders(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        dirs: &[String],
    ) -> Result<Option<FolderWatcher>> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        Ok(files::watch_folders(Path::new(&folder), dirs))
    }

    /// Watches `dirs` inside Project `project_id` (`""` is the checkout root), each without its
    /// subfolders, so open editor tabs can detect on-disk changes.
    pub fn watch_project_folders(
        &self,
        project_id: u32,
        dirs: &[String],
    ) -> Result<Option<FolderWatcher>> {
        let root = self.checkout_path(project_id)?;
        Ok(files::watch_folders(Path::new(&root), dirs))
    }

    /// Watches `dirs` inside an absolute folder `folder` (`""` is `folder` itself), each without
    /// its subfolders, so open editor tabs outside any Project can detect on-disk changes.
    pub fn watch_folder_paths(
        &self,
        folder: &str,
        dirs: &[String],
    ) -> Result<Option<FolderWatcher>> {
        let root = resolve_folder_root(folder)?;
        Ok(files::watch_folders(&root, dirs))
    }

    /// Where a file of a Terminal's folder should open in Code: inside the innermost Project
    /// holding it, or directly in the Terminal's folder when outside every Project.
    /// `path` is resolved inside the folder and may not leave it.
    pub fn terminal_file_target(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        path: &str,
    ) -> Result<TerminalFileTarget> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        let folder_path = Path::new(&folder);
        let full = files::resolve(folder_path, path)?;
        if let Some((project_id, rel)) = self.project_for_resolved_path(&full) {
            return Ok(TerminalFileTarget::Project {
                project_id,
                path: rel,
            });
        }
        let canonical_folder = folder_path
            .canonicalize()
            .unwrap_or_else(|_| folder_path.to_path_buf());
        let rel = relative_forward_slash_path(&canonical_folder, &full)
            .ok_or_else(|| Error::InvalidPath(path.to_string()))?;
        Ok(TerminalFileTarget::Folder {
            root: folder,
            path: rel,
        })
    }

    /// The Project holding a file of the Terminal's folder and the file's path inside that
    /// Project's folder, for opening it in the Code workspace; `None` outside every Project.
    /// `path` is resolved inside the folder and may not leave it.
    pub fn terminal_file_in_project(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        path: &str,
    ) -> Result<Option<(u32, String)>> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        let full = files::resolve(Path::new(&folder), path)?;
        Ok(self.project_for_resolved_path(&full))
    }

    pub fn project_for_resolved_path(&self, full: &Path) -> Option<(u32, String)> {
        let projects = Arc::clone(&self.known_projects.lock_recover());
        projects
            .iter()
            .filter(|project| full.starts_with(&project.root))
            .max_by_key(|project| project.root.components().count())
            .and_then(|project| {
                relative_forward_slash_path(&project.root, full).map(|rel| (project.id, rel))
            })
    }

    /// Shows the Terminal's folder in the OS file manager. Opens something outside the app.
    pub fn reveal_terminal_folder(&self, terminal_id: u32) -> Result<()> {
        let folder = self.terminal(terminal_id)?.live_cwd();
        self.system()
            .reveal_in_finder(dunce::simplified(Path::new(&folder)));
        Ok(())
    }

    /// Shows one entry of the Terminal's folder, selected, in the OS file manager. Opens something
    /// outside the app. `path` is resolved inside the folder and may not leave it;
    /// `expected_folder` is the folder the caller showed, like `create_terminal_file`.
    pub fn reveal_terminal_entry(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        path: &str,
    ) -> Result<()> {
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        let full = files::resolve(Path::new(&folder), path)?;
        // `resolve` canonicalizes; on Windows that is a `\\?\` path Explorer's `/select` ignores.
        self.system().reveal_in_finder(dunce::simplified(&full));
        Ok(())
    }

    /// Shows an existing local path in the OS file manager.
    pub fn reveal_local_path(&self, path: &Path) {
        self.system().reveal_in_finder(dunce::simplified(path));
    }

    /// Opens an existing local file or folder with the OS default application.
    pub fn open_local_path(&self, path: &Path) {
        self.system().open_path(dunce::simplified(path));
    }

    /// The Terminal's folder, refusing one that is no longer `expected`.
    fn terminal_folder(&self, terminal_id: u32, expected: &str) -> Result<String> {
        let folder = self.terminal(terminal_id)?.live_cwd();
        if folder == expected {
            Ok(folder)
        } else {
            Err(Error::InvalidPath(expected.to_string()))
        }
    }

    /// A file of the Project's folder, read and bounded by Core. Capped at 1 MiB.
    pub fn read_file(&self, project_id: u32, path: &str) -> Result<FileContent> {
        files::read_file(Path::new(&self.checkout_path(project_id)?), path)
    }

    /// A file inside an absolute folder (for Terminals outside any Project), capped at 1 MiB.
    pub fn read_folder_file(&self, folder: &str, path: &str) -> Result<FileContent> {
        let root = resolve_folder_root(folder)?;
        files::read_file(&root, path)
    }

    /// A complete binary file of the Project's folder, capped at 16 MiB before allocation.
    pub fn read_binary_file(&self, project_id: u32, path: &str) -> Result<BinaryFileRead> {
        files::read_binary_file(Path::new(&self.checkout_path(project_id)?), path)
    }

    /// A complete binary file inside a Terminal folder, capped at 16 MiB before allocation.
    pub fn read_folder_binary_file(&self, folder: &str, path: &str) -> Result<BinaryFileRead> {
        let root = resolve_folder_root(folder)?;
        files::read_binary_file(&root, path)
    }

    pub fn write_file(
        &self,
        project_id: u32,
        path: &str,
        expected: &str,
        content: &str,
    ) -> Result<()> {
        let root = PathBuf::from(self.checkout_path(project_id)?);
        self.git
            .mutate(&root, || files::write_file(&root, path, expected, content))
    }

    /// Saves a file inside an absolute folder (for Terminals outside any Project).
    pub fn write_folder_file(
        &self,
        folder: &str,
        path: &str,
        expected: &str,
        content: &str,
    ) -> Result<()> {
        let root = resolve_folder_root(folder)?;
        self.git
            .mutate(&root, || files::write_file(&root, path, expected, content))
    }

    pub fn language_tools(&self) -> Vec<LanguageTool> {
        language_server::tools(&self.home)
    }

    pub fn configure_language_server(
        &self,
        language: &str,
        config: LanguageServerConfig,
    ) -> Result<()> {
        language_server::configure(&self.home, language, config)
    }

    pub fn remove_language_server(&self, language: &str) -> Result<()> {
        language_server::remove(&self.home, language)
    }

    pub fn install_language_support(
        &self,
        language: &str,
        progress: impl Fn(&str),
    ) -> Result<LanguageTool> {
        self.language_servers
            .install(&self.home, language, progress)
    }

    pub fn create_file(&self, project_id: u32, path: &str) -> Result<()> {
        files::create_file(Path::new(&self.checkout_path(project_id)?), path)
    }

    pub fn find_files(&self, project_id: u32, query: &str) -> Result<Vec<String>> {
        Ok(files::find_files(
            Path::new(&self.checkout_path(project_id)?),
            query,
        ))
    }

    pub fn find_folder_files(&self, folder: &str, query: &str) -> Result<Vec<String>> {
        let root = resolve_folder_root(folder)?;
        Ok(files::find_files(&root, query))
    }

    pub fn list_project_files(&self, project_id: u32, limit: usize) -> Result<(Vec<String>, bool)> {
        Ok(files::list_files_bounded(
            Path::new(&self.checkout_path(project_id)?),
            limit,
        ))
    }

    pub fn list_folder_files(&self, folder: &str, limit: usize) -> Result<(Vec<String>, bool)> {
        let root = resolve_folder_root(folder)?;
        Ok(files::list_files_bounded(&root, limit))
    }

    pub fn set_editor_dirty(&self, id: String, dirty: bool) {
        let mut editors = self.dirty_editors.lock_recover();
        if dirty {
            editors.insert(id);
        } else {
            editors.remove(&id);
        }
    }

    pub fn dirty_editor_count(&self) -> u32 {
        self.dirty_editors.lock_recover().len() as u32
    }

    pub fn start_language_server(
        &self,
        project_id: u32,
        language: &str,
    ) -> Result<(LanguageServerSummary, crossbeam_channel::Receiver<String>)> {
        if !self.project_trusted(project_id)? {
            return Err(Error::Editor(
                "Trust this Project before starting a language server.".into(),
            ));
        }
        let root = PathBuf::from(self.checkout_path(project_id)?);
        self.language_servers
            .start(&self.home, &root, language, Arc::clone(&self.processes))
    }

    pub fn language_server_message(&self, id: u32, message: &str) -> Result<()> {
        self.language_servers.send(id, message)
    }

    pub fn stop_language_server(&self, id: u32) {
        self.language_servers.stop(id);
    }

    /// `git fetch`, skipped when the last one was under [`FETCH_INTERVAL`] ago.
    /// Returns whether it fetched.
    pub fn fetch_project(&self, project_id: u32) -> Result<bool> {
        self.fetch_project_at(project_id, std::time::Instant::now())
    }

    /// Like [`Core::fetch_project`], with the current time injected.
    pub fn fetch_project_at(&self, project_id: u32, now: std::time::Instant) -> Result<bool> {
        // A folder the user has not acted in yet is not contacted: its own configuration may
        // name what a fetch would run.
        if !self.project_acted_upon(project_id)? {
            return Ok(false);
        }
        let checkout = self.main_checkout(project_id)?;
        self.git.fetch(&checkout, now)
    }

    /// Replaces the directories `gh` is looked up in (default: the process PATH
    /// plus Homebrew's). Tests put a fake `gh` alone on it.
    pub fn set_gh_search_path(&self, dirs: Option<Vec<PathBuf>>) {
        self.gh.set_search_path(dirs);
    }

    /// Branches on GitHub that can be selected as a pull request's base.
    pub fn pull_request_base_branches(&self, project_id: u32) -> Result<Vec<String>> {
        github::pull_request_base_branches(&self.gh, &self.main_checkout(project_id)?)
    }

    /// Availability of GitHub CLI for issues, and guidance if missing/logged out.
    pub fn issues_state(&self, project_id: u32) -> Result<IssuesState> {
        Ok(github::issues_state(
            &self.gh,
            &self.main_checkout(project_id)?,
        ))
    }

    /// Global GitHub CLI authentication status (username and host when signed in).
    pub fn github_account_status(&self) -> GithubAccountStatus {
        github::account_status(&self.gh, &self.home)
    }

    /// Open or closed issues of the repository, optionally only the user's own and
    /// narrowed by a search of titles and numbers, or by GitHub qualifiers such as `label:bug`.
    pub fn list_issues(
        &self,
        project_id: u32,
        closed: bool,
        mine: bool,
        search: &str,
    ) -> Result<Vec<IssueSummary>> {
        github::list_issues(
            &self.gh,
            &self.main_checkout(project_id)?,
            closed,
            mine,
            search,
        )
    }

    /// Detailed issue with its description, status and comments.
    pub fn issue_detail(&self, project_id: u32, number: u32) -> Result<IssueDetail> {
        github::issue_detail(&self.gh, &self.main_checkout(project_id)?, number, false)
    }

    /// [`Core::issue_detail`] for a background poll: it reads only the first page of the
    /// Activity Timeline, reusing the rest from a full read made in the last few minutes.
    pub fn poll_issue_detail(&self, project_id: u32, number: u32) -> Result<IssueDetail> {
        github::issue_detail(&self.gh, &self.main_checkout(project_id)?, number, true)
    }

    /// The files of the repository's issue templates directory on GitHub.
    pub fn issue_templates(&self, project_id: u32) -> Result<Vec<IssueTemplateFile>> {
        github::issue_templates(&self.gh, &self.main_checkout(project_id)?)
    }

    /// Creates an issue with title, body, assignees and labels.
    pub fn create_issue(
        &self,
        project_id: u32,
        title: &str,
        body: &str,
        assignees: &[String],
        labels: &[String],
    ) -> Result<IssueSummary> {
        github::create_issue(
            &self.gh,
            &self.main_checkout(project_id)?,
            title,
            body,
            assignees,
            labels,
        )
    }

    /// Rewrites a comment of a pull request or an issue.
    pub fn edit_comment(&self, project_id: u32, id: &str, body: &str) -> Result<()> {
        github::edit_comment(&self.gh, &self.main_checkout(project_id)?, id, body)
    }

    /// Deletes a comment of a pull request or an issue.
    pub fn delete_comment(&self, project_id: u32, id: &str) -> Result<()> {
        github::delete_comment(&self.gh, &self.main_checkout(project_id)?, id)
    }

    /// Adds or removes the signed-in user's reaction on an issue, a pull request, a comment
    /// or a review, by its GraphQL node id.
    pub fn toggle_reaction(
        &self,
        project_id: u32,
        subject_id: &str,
        content: ReactionContent,
        add: bool,
    ) -> Result<()> {
        github::toggle_reaction(
            &self.gh,
            &self.main_checkout(project_id)?,
            subject_id,
            content,
            add,
        )
    }

    /// Adds a comment to an issue.
    pub fn comment_issue(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        github::comment_issue(&self.gh, &self.main_checkout(project_id)?, number, body)
    }

    /// Closes an issue with a reason, and a comment when given.
    pub fn close_issue(
        &self,
        project_id: u32,
        number: u32,
        reason: IssueCloseReason,
        comment: &str,
    ) -> Result<()> {
        github::close_issue(
            &self.gh,
            &self.main_checkout(project_id)?,
            number,
            reason,
            comment,
        )
    }

    /// Reopens a closed issue.
    pub fn reopen_issue(&self, project_id: u32, number: u32) -> Result<()> {
        github::reopen_issue(&self.gh, &self.main_checkout(project_id)?, number)
    }

    /// Sets an issue's status; a closing status closes it. `duplicate_of` names the issue a
    /// duplicate repeats.
    pub fn set_issue_status(
        &self,
        project_id: u32,
        number: u32,
        status_id: &str,
        duplicate_of: Option<u32>,
    ) -> Result<()> {
        github::set_issue_status(
            &self.gh,
            &self.main_checkout(project_id)?,
            number,
            status_id,
            duplicate_of,
        )
    }

    /// Changes an issue's title, description, assignees and labels.
    pub fn edit_issue(&self, project_id: u32, number: u32, edit: &IssueEdit) -> Result<()> {
        github::edit_issue(&self.gh, &self.main_checkout(project_id)?, number, edit)
    }

    /// Opens a GitHub link, such as a check's run, in the system browser.
    pub fn open_link(&self, url: &str) -> Result<()> {
        self.system().open_url(github::checked_url(url)?);
        Ok(())
    }

    /// An image embedded in an issue or pull request of the Project's repository, as a
    /// `data:` URL. Network access: see [`github::fetch_github_image`]; it reads only GitHub's
    /// image hosts, refuses everything else before connecting and returns raster images only.
    pub fn fetch_github_image(&self, project_id: u32, url: &str) -> Result<String> {
        github::fetch_github_image(&self.gh, &self.main_checkout(project_id)?, url)
    }

    /// Resolves and fetches the avatar for a GitHub user or GitHub App bot (`app/<slug>` or
    /// `<slug>[bot]`) as a `data:` URL.
    pub fn fetch_github_avatar(
        &self,
        project_id: u32,
        login: &str,
        size_px: u32,
    ) -> Result<String> {
        github::fetch_github_avatar(&self.gh, &self.main_checkout(project_id)?, login, size_px)
    }

    /// Opens a link on a host outside the allowlist, after the user confirmed the host.
    pub fn open_confirmed_link(&self, url: &str) -> Result<()> {
        self.system().open_url(github::confirmed_url(url)?);
        Ok(())
    }

    /// Opens an `http` or `https` link explicitly clicked by the user in a Terminal.
    pub fn open_terminal_link(&self, url: &str) -> Result<()> {
        self.system().open_url(github::terminal_url(url)?);
        Ok(())
    }

    /// Open pull requests of the Project's repository: only the user's own, if
    /// `mine`, and matching the search, if not empty: titles and numbers, or GitHub
    /// qualifiers such as `label:bug`.
    pub fn list_pull_requests(
        &self,
        project_id: u32,
        mine: bool,
        search: &str,
    ) -> Result<Vec<PullRequest>> {
        github::list_pull_requests(&self.gh, &self.main_checkout(project_id)?, mine, search)
    }

    /// A pull request's description, checks, conversation, allowed merge
    /// methods and changed files.
    pub fn pull_request_detail(&self, project_id: u32, number: u32) -> Result<PullRequestDetail> {
        github::pull_request_detail(&self.gh, &self.main_checkout(project_id)?, number, false)
    }

    /// [`Core::pull_request_detail`] for a background poll: it reads only the first page of the
    /// Activity Timeline, reusing the rest from a full read made in the last few minutes.
    pub fn poll_pull_request_detail(
        &self,
        project_id: u32,
        number: u32,
    ) -> Result<PullRequestDetail> {
        github::pull_request_detail(&self.gh, &self.main_checkout(project_id)?, number, true)
    }

    /// The number of the pull request `link` points at, when the user just opened it in the
    /// Project's repository: open, their own and no older than `since`.
    pub fn new_pull_request(
        &self,
        project_id: u32,
        link: &str,
        since: SystemTime,
    ) -> Result<Option<u32>> {
        github::new_pull_request(&self.gh, &self.main_checkout(project_id)?, link, since)
    }

    /// The pull request the user opened from the branch checked out in `folder`, no earlier
    /// than `since`; `None` when `folder` is in another repository than the Project's.
    pub fn new_pull_request_on_branch(
        &self,
        project_id: u32,
        folder: &Path,
        since: SystemTime,
    ) -> Result<Option<NewPullRequest>> {
        if !branch::same_repository(folder, &self.main_checkout(project_id)?) {
            return Ok(None);
        }
        github::new_pull_request_on_branch(&self.gh, folder, since)
    }

    /// The branch checked out in `folder`; `None` when detached or not a repository.
    pub fn folder_branch(&self, folder: &Path) -> Option<String> {
        git::current_branch(folder).ok().flatten()
    }

    /// Adds a conversation comment to a pull request.
    pub fn comment_pull_request(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        github::comment_pull_request(&self.gh, &self.main_checkout(project_id)?, number, body)
    }

    /// Moves a pull request out of draft (`draft` false), or back into it.
    pub fn set_pull_request_draft(&self, project_id: u32, number: u32, draft: bool) -> Result<()> {
        github::set_pull_request_draft(&self.gh, &self.main_checkout(project_id)?, number, draft)
    }

    /// Brings a pull request's branch up to date with its base.
    pub fn update_pull_request_branch(&self, project_id: u32, number: u32) -> Result<()> {
        github::update_pull_request_branch(&self.gh, &self.main_checkout(project_id)?, number)
    }

    /// The people and labels a pull request's settings can pick from.
    pub fn pull_request_candidates(&self, project_id: u32) -> Result<PullRequestCandidates> {
        github::pull_request_candidates(&self.gh, &self.main_checkout(project_id)?)
    }

    /// Changes a pull request's reviewers, assignees and labels.
    pub fn edit_pull_request(
        &self,
        project_id: u32,
        number: u32,
        edit: &PullRequestEdit,
    ) -> Result<()> {
        github::edit_pull_request(&self.gh, &self.main_checkout(project_id)?, number, edit)
    }

    /// Closes a pull request on GitHub without merging it.
    pub fn close_pull_request(&self, project_id: u32, number: u32) -> Result<()> {
        github::close_pull_request(&self.gh, &self.main_checkout(project_id)?, number)
    }

    fn main_checkout(&self, project_id: u32) -> Result<PathBuf> {
        Ok(PathBuf::from(self.checkout_path(project_id)?))
    }

    pub fn subscribe_terminal(
        &self,
        terminal_id: u32,
    ) -> Result<crossbeam_channel::Receiver<Vec<u8>>> {
        Ok(self.terminal(terminal_id)?.subscribe())
    }

    /// Whether a Terminal's shell output has ended (see `TerminalSession::output_ended`).
    pub fn terminal_output_ended(&self, terminal_id: u32) -> Result<bool> {
        Ok(self.terminal(terminal_id)?.output_ended())
    }

    pub fn write_terminal(&self, terminal_id: u32, bytes: &[u8]) -> Result<()> {
        let session = self.terminal(terminal_id)?;
        self.mark_terminal_project_acted_upon(terminal_id)?;
        session.write(bytes)
    }

    pub fn interrupt_terminal(&self, terminal_id: u32) -> Result<()> {
        self.terminal(terminal_id)?.interrupt()
    }

    pub fn run_terminal_block(&self, terminal_id: u32, command: &str, token: &str) -> Result<()> {
        let session = self.terminal(terminal_id)?;
        self.mark_terminal_project_acted_upon(terminal_id)?;
        session.run_block(command, token)
    }

    /// Marks the Project the Terminal is in now acted upon, once per Terminal and Project.
    fn mark_terminal_project_acted_upon(&self, terminal_id: u32) -> Result<()> {
        let Some(project) = self.terminal(terminal_id)?.place.current().project_id else {
            return Ok(());
        };
        let first = self
            .acted_terminals
            .lock_recover()
            .insert((terminal_id, project));
        if !first {
            return Ok(());
        }
        let result = self.mark_project_acted_upon(project);
        if result.is_err() {
            // Not written: the next keystroke tries again.
            self.acted_terminals
                .lock_recover()
                .remove(&(terminal_id, project));
        }
        result
    }

    /// Completes `line` at `cursor` in the folder the terminal's shell is in now.
    pub fn complete_terminal(
        &self,
        terminal_id: u32,
        line: &str,
        cursor: usize,
    ) -> Result<TerminalCompletion> {
        let session = self.terminal(terminal_id)?;
        let cwd = session.live_cwd();
        terminal_completion::complete(&session, line, cursor, &cwd, &self.user_home)
    }

    pub fn resize_terminal(&self, terminal_id: u32, rows: u16, cols: u16) -> Result<()> {
        self.terminal(terminal_id)?.resize(rows, cols)
    }

    fn terminal(&self, id: u32) -> Result<Arc<TerminalSession>> {
        self.terminals
            .lock_recover()
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::Terminal(format!("unknown terminal {id}")))
    }

    fn expand_home(&self, root: &str) -> PathBuf {
        expand_home_for(&self.user_home, root)
    }
}

fn user_home_dir() -> PathBuf {
    let raw = if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    };
    raw.map(PathBuf::from).unwrap_or_default()
}

fn expand_home_for(user_home: &Path, root: &str) -> PathBuf {
    match root.strip_prefix('~') {
        Some("") => user_home.to_path_buf(),
        Some(rest) if rest.starts_with('/') || rest.starts_with('\\') => user_home.join(&rest[1..]),
        _ => PathBuf::from(root),
    }
}

/// Strips legacy Windows `\\?\` verbatim prefixes from `projects.path`, merging into any
/// existing simplified row so existing databases get clean paths for Explorer, Git, and LSPs.
fn normalize_verbatim_project_paths(db: &Connection) {
    let Ok(mut stmt) = db.prepare("SELECT id, path FROM projects WHERE substr(path, 1, 4) = ?1")
    else {
        return;
    };
    let Ok(rows) = stmt.query_map([r"\\?\"], |r| {
        Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?))
    }) else {
        return;
    };
    let candidates: Vec<(u32, String)> = rows.flatten().collect();
    drop(stmt);
    for (id, raw) in candidates {
        let simplified = dunce::simplified(Path::new(&raw))
            .to_string_lossy()
            .into_owned();
        if simplified == raw {
            continue;
        }
        let existing_id: Option<u32> = db
            .query_row(
                "SELECT id FROM projects WHERE path = ?1",
                [&simplified],
                |r| r.get(0),
            )
            .ok();
        if let Some(target_id) = existing_id {
            diag::best_effort(
                "merge verbatim project metadata",
                db.execute(
                    "UPDATE projects
                     SET acted_upon = MAX(acted_upon, (SELECT acted_upon FROM projects WHERE id = ?2)),
                         last_used_at = COALESCE(
                             MAX(last_used_at, (SELECT last_used_at FROM projects WHERE id = ?2)),
                             last_used_at,
                             (SELECT last_used_at FROM projects WHERE id = ?2)
                         ),
                         trusted = COALESCE(trusted, (SELECT trusted FROM projects WHERE id = ?2))
                     WHERE id = ?1",
                    (target_id, id),
                ),
            );
            diag::best_effort(
                "delete duplicate verbatim project",
                db.execute("DELETE FROM projects WHERE id = ?1", [id]),
            );
        } else {
            diag::best_effort(
                "normalize verbatim project path",
                db.execute(
                    "UPDATE projects SET path = ?1 WHERE id = ?2",
                    (simplified, id),
                ),
            );
        }
    }
}

/// The id and stored folder of every non-hidden Project.
fn known_project_rows(db: &Connection) -> Result<Vec<(u32, String)>> {
    let mut stmt = db.prepare("SELECT id, path FROM projects WHERE hidden = 0")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The Projects among `rows` whose folder still exists, with their canonical folder. Touches
/// the file system, so it runs without the database lock.
fn known_projects(rows: Vec<(u32, String)>) -> Vec<place::KnownProject> {
    rows.into_iter()
        .filter_map(|(id, path)| {
            let root = Path::new(&path).canonicalize().ok()?;
            Some(place::KnownProject { id, root })
        })
        .collect()
}

/// Ends the shells together, so their grace periods overlap instead of adding up.
fn close_sessions(sessions: &[Arc<TerminalSession>]) {
    std::thread::scope(|scope| {
        for session in sessions {
            scope.spawn(|| session.close());
        }
    });
}

fn relative_forward_slash_path(root: &Path, full: &Path) -> Option<String> {
    let inside = full.strip_prefix(root).ok()?;
    let parts: Vec<_> = inside
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

fn resolve_folder_root(folder: &str) -> Result<PathBuf> {
    let path = Path::new(folder);
    if folder.is_empty() || !path.is_absolute() || !path.is_dir() {
        return Err(Error::InvalidPath(folder.to_string()));
    }
    Ok(path.to_path_buf())
}

impl Drop for Core {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_home_handles_forward_and_backslash_separators() {
        let home = Path::new("/Users/ada");
        assert_eq!(expand_home_for(home, "~"), home);
        assert_eq!(expand_home_for(home, "~/Projects"), home.join("Projects"));
        assert_eq!(expand_home_for(home, r"~\Projects"), home.join("Projects"));
        assert_eq!(
            expand_home_for(home, "~other/Projects"),
            PathBuf::from("~other/Projects")
        );
    }

    #[cfg(windows)]
    #[test]
    fn normalize_verbatim_project_paths_strips_prefix_and_merges_duplicates() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE projects (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                path TEXT NOT NULL UNIQUE,
                hidden INTEGER NOT NULL DEFAULT 0,
                acted_upon INTEGER NOT NULL DEFAULT 0,
                last_used_at TEXT,
                trusted INTEGER
            );",
        )
        .unwrap();

        db.execute(
            "INSERT INTO projects (id, name, path, acted_upon, last_used_at, trusted)
             VALUES (1, 'oxide', ?1, 1, '2026-01-02T00:00:00.000Z', 1)",
            [r"\\?\C:\Users\ada\Documents\oxide"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO projects (id, name, path, acted_upon, last_used_at, trusted)
             VALUES (2, 'dup', ?1, 1, '2026-01-03T00:00:00.000Z', 1)",
            [r"\\?\C:\Users\ada\Documents\dup"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO projects (id, name, path, acted_upon, last_used_at, trusted)
             VALUES (3, 'dup', ?1, 0, NULL, NULL)",
            [r"C:\Users\ada\Documents\dup"],
        )
        .unwrap();

        normalize_verbatim_project_paths(&db);

        type NormalizedRow = (u32, String, i64, Option<String>, Option<i64>);
        let mut stmt = db
            .prepare("SELECT id, path, acted_upon, last_used_at, trusted FROM projects ORDER BY id")
            .unwrap();
        let rows: Vec<NormalizedRow> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        assert_eq!(
            rows,
            vec![
                (
                    1,
                    r"C:\Users\ada\Documents\oxide".to_string(),
                    1,
                    Some("2026-01-02T00:00:00.000Z".to_string()),
                    Some(1),
                ),
                (
                    3,
                    r"C:\Users\ada\Documents\dup".to_string(),
                    1,
                    Some("2026-01-03T00:00:00.000Z".to_string()),
                    Some(1),
                ),
            ]
        );
    }
}
