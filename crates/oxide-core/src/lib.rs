//! Oxide Core: the application logic that does not draw, with no dependency on the UI framework.
//!
//! **Owns.** Projects and their trust, storage (the database and its migrations), Terminals (the
//! shells on PTYs, Command block parsing, completion, branch and status), files and the folder
//! watcher, Git, GitHub (issues, pull requests, issue templates), language servers (install and
//! lifecycle), SSH hosts and uploads, local servers and memory, and the in-app update check,
//! download and signature verification (ADR-0016, ADR-0021). Tests drive it headless, with real
//! shells, a fake `gh` and temporary repositories.
//!
//! **Does not own.** Anything that draws or reads input (the `*-ui` crates and `oxide-app`), the
//! rules of the Code workspace and the language server protocol client (`oxide-code`), or code
//! that exists on one OS only (`oxide-platform`).
//!
//! **Entry points.** [`Core`] is the one type the UI calls, in-process. Its operations are grouped by
//! area, one module each (`projects`, `terminal`, `files`, `git`, `github`, `language_server`,
//! `updates`, `ssh_hosts`, `ssh_upload`, `system`); this root module only declares them, re-exports
//! their types and holds `Core`'s construction and shutdown.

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
mod projects;
mod redact;
mod remote_daemon;
mod search;
mod sftp_files;
mod ssh_config;
mod ssh_hosts;
mod ssh_known_hosts;
mod ssh_transport;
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
pub use files::import::ImportedEntry;
pub use files::{
    BinaryFileContent, BinaryFileRead, FileContent, FileEntry, FolderListing, FolderWatcher,
    MAX_FILE_BYTES, MAX_MEDIA_BYTES, TerminalFileTarget, list_dir,
};
pub use git::{
    FETCH_INTERVAL, GitDiffHunk, GitDiffHunkKind, GitFileStatus, git_diff_hunks_at,
    git_file_statuses_at, git_head_content_at, parse_porcelain_z_status, parse_unified_diff_hunks,
};
pub use github::{
    CheckState, CheckboxOption, ContactLink, CreatedPullRequest, FormAnswer, FormAnswers,
    FormElement, GithubAccountStatus, GithubAvailability, GithubRepository, GithubTarget,
    IssueCloseReason, IssueDetail, IssueEdit, IssueStatus, IssueSummary, IssueTemplateFile,
    IssueTemplateSet, IssuesState, LinkedIssue, MergeMethod, MergeState, NewPullRequest,
    ParsedIssueTemplate, PullRequest, PullRequestCandidates, PullRequestCheck, PullRequestDetail,
    PullRequestDraft, PullRequestEdit, PullRequestFilter, PullRequestInput, PullRequestLabel,
    PullRequestListStatus, PullRequestPhase, PullRequestReadiness, PullRequestReviewer,
    PullRequestSetting, ReactionContent, ReactionGroup, ReviewDecision, ReviewState, SignedImage,
    TimelineAction, TimelineClosed, TimelineComment, TimelineCommit, TimelineForcePush,
    TimelineItem, TimelineLabel, TimelineMerge, TimelinePerson, TimelineReference, TimelineRename,
    TimelineReview, UnsetPullRequestSetting, initial_answers, missing_required,
    parse_issue_templates, pull_request_link, render_form_body,
};
pub use language_server::{LanguageServerConfig, LanguageServerSummary, LanguageTool};
pub use local_servers::{LocalProgram, LocalServers, TerminalPrograms, local_server_url};
pub use memory::{MemoryUsage, TerminalMemory};
pub use oxide_platform::secrets::SecretError;
pub use oxide_platform::{AvailableShell, ShellKind};
pub use oxide_platform::{ListeningPort, ProcessRow};
pub use oxide_remote::protocol::{RemoteSessionInfo, RemoteTerminalStatus};
pub use place::TerminalPlace;
pub use projects::{ProjectSummary, ProjectTrustState};
pub use remote_daemon::{
    RemoteTarget, SshTransportMode, verify_remote_binary, verify_remote_binary_with_key,
};
pub use search::{
    DEFAULT_MAX_MATCHES_PER_FILE, DEFAULT_MAX_SEARCH_FILE_BYTES, DEFAULT_MAX_SEARCH_RESULTS,
    FileReplaceOutcome, FileSearchResults, MAX_SEARCH_LINE_CHARS, ReplaceResult, SearchCancel,
    SearchMatch, SearchOptions, SearchResults, parse_glob_list, replace_in_files, replace_in_text,
    search_in_dir,
};
pub use ssh_config::SshConfigHost;
pub use ssh_hosts::{
    SSH_SECRET_SERVICE, SshAuthMode, SshHost, SshHostDraft, SshHostValidation, SshKeyFile,
    parse_ssh_host_port, validate_ssh_host_address, validate_ssh_host_alias,
};
pub use ssh_known_hosts::HostKeyVerification;
pub use ssh_transport::{
    RemoteDaemonInstallPolicy, RemoteProject, SshConnectOptions, SshConnectOutcome,
    SshConnectionInfo, SshHostTarget, SshTrustedHostKey,
};
pub use ssh_upload::{
    SSH_VALUE_FLAGS, SshTransferRunner, SshUploadCancel, SshUploadItem, SshUploadProgress,
    SshUploadTarget, normalize_command_token, parse_ssh_upload_target, remote_upload_command,
    safe_remote_filename, strip_command_wrappers, tokenize_first_segment,
};
pub use system::{SleepAssertion, System, system_fonts};
pub use terminal::RemoteTerminalEvent;
pub use terminal::{
    AltScreenFilter, AltScreenSplit, BlockEvent, BlockParser, DEFAULT_SSH_UPLOAD_MAX_MB,
    MAX_SSH_UPLOAD_MAX_MB, MIN_SSH_UPLOAD_MAX_MB, TerminalSettings, TerminalSshHost,
    TerminalSummary, normalize_vt_sequences, validate_terminal_url,
};
pub use updates::{
    AvailableUpdate, CHECK_INTERVAL, InstallChannel, InstallLocation, LastCheck, UpdateError,
    UpdateOperation, UpdateState,
};

use oxide_platform::registry::ProcessRegistry;
use projects::{known_project_rows, known_projects, normalize_verbatim_project_paths};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use system::NoSystem;
use terminal::TerminalSession;

const DB_FILE: &str = "oxide.db";
const PROCESSES_FILE: &str = "processes.json";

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
    known_hosts_lock: Mutex<()>,
    ssh: Arc<ssh_transport::SshManager>,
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
            known_hosts_lock: Mutex::new(()),
            ssh: Arc::new(ssh_transport::SshManager::new()?),
            updates: updates::UpdateTracker::new(),
        })
    }

    /// Ends every shell and language server, escalating SIGTERM to SIGKILL, and returns once
    /// their processes are gone. Safe to call more than once; also runs when Core is dropped.
    pub fn shutdown(&self) {
        self.language_servers.shutdown();
        self.detach_persistent_and_close_local_terminals();
        self.disconnect_all_ssh_hosts();
        let closing: Vec<_> = self.closing_terminals.lock_recover().drain(..).collect();
        for handle in closing {
            diag::best_effort(
                "join terminal close",
                handle.join().map_err(|_| "the closing thread panicked"),
            );
        }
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
}

fn user_home_dir() -> PathBuf {
    let raw = if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    };
    raw.map(PathBuf::from).unwrap_or_default()
}

impl Drop for Core {
    fn drop(&mut self) {
        self.shutdown();
    }
}
