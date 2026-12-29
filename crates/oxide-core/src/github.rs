//! GitHub through the `gh` CLI. The token never leaves `gh`, and the repository
//! is whatever `gh` resolves from the checkout. Nothing here runs unless the
//! user asked: there is no polling.

use crate::git;
use crate::redact::redact_url_credentials;
use crate::{Error, Result};
use oxide_platform::command::find_in;
use oxide_platform::sync::LockExt as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

mod image;
mod operations;
mod origin;
mod reactions;
mod templates;
mod timeline;
pub use image::{SignedImage, fetch_github_image};
pub use origin::{NewPullRequest, new_pull_request, new_pull_request_on_branch, pull_request_link};
pub use reactions::{ReactionContent, ReactionGroup, toggle_reaction};
pub use templates::{
    CheckboxOption, ContactLink, FormAnswer, FormAnswers, FormElement, IssueTemplateSet,
    ParsedIssueTemplate, initial_answers, missing_required, parse_issue_templates,
    render_form_body,
};
use timeline::{Subject, Timeline};
pub use timeline::{
    TimelineAction, TimelineClosed, TimelineComment, TimelineCommit, TimelineForcePush,
    TimelineItem, TimelineLabel, TimelineMerge, TimelinePerson, TimelineReference, TimelineRename,
    TimelineReview,
};

const INSTALL_GUIDANCE: &str =
    "Install the GitHub CLI (https://cli.github.com), then run `gh auth login`.";
const LOGIN_GUIDANCE: &str = "The GitHub CLI is not logged in. Run `gh auth login` in a terminal.";

/// How long a passing `gh auth status`, and a repository's default branch, are reused.
/// Each costs a round trip to GitHub, and the Pull request Surface needs both on every load.
const CACHE_TTL: Duration = Duration::from_secs(300);

/// Where a GUI app, which inherits a minimal PATH, may find `gh`.
const UNIX_FALLBACK_DIRS: [&str; 4] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/snap/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// Commits listed when prefilling a pull request.
const MAX_PREFILL_COMMITS: usize = 50;

/// Which repository a GitHub operation targets: a local Project or a resolved `owner/repo` slug.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GithubTarget {
    /// A local Project's checkout.
    Project(u32),
    /// A resolved `owner/repo` slug (for example from an SSH Terminal's GitHub remote).
    RemoteRepo(String),
}

impl From<u32> for GithubTarget {
    fn from(project_id: u32) -> Self {
        Self::Project(project_id)
    }
}

/// Where `gh` resolves its target repository: a local checkout directory or an explicit
/// `owner/repo` slug with an existing local working directory.
#[derive(Debug, Clone, Copy)]
pub(crate) enum RepoLocation<'a> {
    Local(&'a Path),
    Remote { cwd: &'a Path, slug: &'a str },
}

impl<'a> RepoLocation<'a> {
    pub(crate) fn cwd(self) -> &'a Path {
        match self {
            Self::Local(cwd) | Self::Remote { cwd, .. } => cwd,
        }
    }

    fn cache_key(self) -> String {
        match self {
            Self::Local(cwd) => cwd.to_string_lossy().into_owned(),
            Self::Remote { slug, .. } => format!("remote:{slug}"),
        }
    }
}

/// Extracts a safe `owner/repo` slug from a GitHub remote URL (`https://`, `ssh://`, `git://`,
/// or SCP-style `git@github.com:owner/repo.git`). Returns `None` for non-GitHub URLs or invalid
/// slugs.
pub(crate) fn parse_github_owner_repo(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let path = if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("ssh://"))
        .or_else(|| trimmed.strip_prefix("git://"))
    {
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
        let host = host_port.split(':').next()?;
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else if let Some((user_host, path)) = trimmed.split_once(':') {
        let host = user_host.rsplit_once('@').map_or(user_host, |(_, h)| h);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else {
        return None;
    };

    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    if !is_safe_github_segment(owner) || !is_safe_github_segment(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

pub(crate) fn validate_github_slug(slug: &str) -> std::result::Result<(&str, &str), String> {
    let Some((owner, repo)) = slug.split_once('/') else {
        return Err(format!("Invalid GitHub repository '{slug}'."));
    };
    if !is_safe_github_segment(owner) || !is_safe_github_segment(repo) || owner.starts_with('-') {
        return Err(format!("Invalid GitHub repository '{slug}'."));
    }
    Ok((owner, repo))
}

fn is_safe_github_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains("..")
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GithubAvailability {
    Ready,
    Missing,
    LoggedOut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubAccountStatus {
    pub authenticated: bool,
    pub username: Option<String>,
    pub host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u32,
    pub title: String,
    pub url: String,
    pub draft: bool,
    pub base: String,
    pub head: String,
    /// The head branch lives in a fork, so its name says nothing about this repository.
    pub cross_repository: bool,
    pub author: String,
    pub created_at: String,
    /// CI, conflicts and review as the list reads them; `None` when the row came without them.
    pub status: Option<PullRequestListStatus>,
}

/// What a pull request row needs to show its merge readiness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListStatus {
    pub checks: Vec<PullRequestCheck>,
    pub merge_state: MergeState,
    pub review_decision: Option<ReviewDecision>,
    /// The signed-in user administers the repository, so a pending review does not stop them.
    pub viewer_is_admin: bool,
}

/// Where a pull request stands, as a pull request row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestPhase {
    Draft,
    Open,
    Merged,
    Closed,
}

/// Which open pull requests a list keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PullRequestFilter {
    #[default]
    All,
    /// The ones the user opened.
    Mine,
    /// The ones waiting for a review from the user, or from a team they are in.
    ReviewRequested,
}

/// How `gh pr merge` combines the commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    fn flag(self) -> &'static str {
        match self {
            MergeMethod::Merge => "--merge",
            MergeMethod::Squash => "--squash",
            MergeMethod::Rebase => "--rebase",
        }
    }

    fn name(self) -> &'static str {
        match self {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckState {
    Success,
    Failure,
    Pending,
    /// Completed without passing or failing. Does not hold the merge up.
    Neutral,
    /// Did not run, for example a workflow its path filter left out. Does not hold the merge up.
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCheck {
    pub name: String,
    pub state: CheckState,
    /// Waiting for a runner to start (e.g. `QUEUED`, `WAITING`, `REQUESTED`, `PENDING`),
    /// as opposed to actively executing (`IN_PROGRESS`). Only meaningful when `state == Pending`.
    #[serde(default)]
    pub queued: bool,
    /// Where GitHub shows the run, to find out why it failed.
    pub url: Option<String>,
    /// Whether branch protection requires it to pass before merging. GitHub's merge box counts
    /// only these, so a matrix job or an optional check does not hold the merge up.
    pub required: bool,
    /// A failure because time ran out (no runner picked the job up, or a job or step reached its
    /// limit), not because of the code. Complete only in the detail of a live pull request, which
    /// reads the annotations; elsewhere only GitHub's own `TIMED_OUT` conclusion counts.
    pub timed_out: bool,
    /// The GitHub Actions workflow run it belongs to.
    pub run_id: Option<u64>,
}

/// Whether the pull request can be merged as it is, as GitHub's merge box decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeState {
    Clean,
    /// The branch conflicts with its base.
    Conflicting,
    /// The base has moved on.
    Behind,
    /// Required reviews or checks are missing.
    Blocked,
    /// Checks that are not required are failing.
    Unstable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewState {
    /// Asked for a review, has not given one.
    Requested,
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewer {
    pub login: String,
    pub state: ReviewState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestLabel {
    pub name: String,
    /// Hex without the `#`.
    pub color: String,
}

/// Who and what a pull request or an issue can be assigned, for the settings pickers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCandidates {
    pub users: Vec<String>,
    pub labels: Vec<PullRequestLabel>,
    /// The repository they belong to, as `owner/repo`.
    pub repository: String,
    /// The signed-in GitHub user; empty when `gh` could not tell.
    pub viewer: String,
}

/// Changes to a pull request's reviewers, assignees and labels.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestEdit {
    pub add_reviewers: Vec<String>,
    pub remove_reviewers: Vec<String>,
    pub add_assignees: Vec<String>,
    pub remove_assignees: Vec<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
}

/// Everything the Pull request Surface shows for one pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDetail {
    pub pull_request: PullRequest,
    pub phase: PullRequestPhase,
    pub body: String,
    pub checks: Vec<PullRequestCheck>,
    pub merge_state: MergeState,
    pub review_decision: Option<ReviewDecision>,
    pub reviewers: Vec<PullRequestReviewer>,
    pub assignees: Vec<String>,
    pub labels: Vec<PullRequestLabel>,
    pub additions: u32,
    pub deletions: u32,
    /// The signed-in GitHub user.
    pub viewer: String,
    /// The merge methods the repository allows.
    pub merge_methods: Vec<MergeMethod>,
    /// The method GitHub's own merge box would preselect for the user.
    pub default_merge_method: Option<MergeMethod>,
    /// Whether the repository deletes merged branches on its own.
    pub delete_branch_on_merge: bool,
    /// Whether the signed-in user has write/maintain/admin permission to merge in this repo.
    pub viewer_can_merge: bool,
    /// The viewer has admin permission on the repository.
    pub viewer_is_admin: bool,
    /// The number of changed files.
    pub changed_files: u32,
    /// GitHub's GraphQL node id of the pull request; empty when the timeline could not be read.
    pub node_id: String,
    /// Comments, reviews, commits and activity, oldest first. Only the comments and reviews
    /// when GitHub refused the timeline query.
    pub timeline: Vec<TimelineItem>,
    /// Whether GitHub has more activity than Oxide read; every comment and review is still in
    /// `timeline`, but those only `gh` gave carry no reactions (`None`) and no signed images,
    /// so their private attachments stay unresolved.
    pub timeline_truncated: bool,
    /// The reactions on the description; none when GitHub refused the timeline query.
    pub reactions: Vec<ReactionGroup>,
    /// Signed URLs for the private user attachments shown in the description, comments and
    /// reviews; empty when the timeline could not be read.
    pub signed_images: Vec<SignedImage>,
}

/// The form a new pull request starts from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDraft {
    pub title: String,
    pub body: String,
    pub base: String,
    pub head: String,
    /// What a pull request of `head` into `base` would do.
    pub readiness: PullRequestReadiness,
    /// Whether `head` is a main branch, which a pull request cannot be opened from: only
    /// when no other local branch exists to offer instead.
    pub protected: bool,
    /// The local branches a pull request can be opened from, most recently committed first;
    /// main branches are left out.
    pub heads: Vec<String>,
}

/// What opening a pull request of one branch into another would do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReadiness {
    /// How many commits the head has beyond the base; `None` when neither the base nor its
    /// remote-tracking branch exists locally, so it cannot be told.
    pub commits_beyond: Option<u32>,
    /// Whether the head must be pushed before the pull request can be opened.
    pub needs_push: bool,
    /// The pull request already open for the same two branches; `None` also when GitHub could
    /// not be asked.
    pub open_pull_request: Option<PullRequest>,
}

/// One of the settings a new pull request can be given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestSetting {
    Reviewers,
    Assignees,
    Labels,
}

/// A setting GitHub refused on a pull request it had already created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsetPullRequestSetting {
    pub setting: PullRequestSetting,
    pub reason: String,
}

/// A pull request just opened, with the chosen settings that could not be applied to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedPullRequest {
    pub pull_request: PullRequest,
    pub not_set: Vec<UnsetPullRequestSetting>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestInput {
    pub title: String,
    pub body: String,
    pub base: String,
    /// The local branch to open the pull request from; it need not be checked out.
    pub head: String,
    pub draft: bool,
    pub reviewers: Vec<String>,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
}

/// One of the user's GitHub repositories, as offered for cloning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubRepository {
    pub name_with_owner: String,
    pub description: String,
    pub is_private: bool,
}

enum GhError {
    Missing,
    Failed(String),
}

/// Runs `command` with `input` on its standard input, closing it so the child can finish.
fn pipe_stdin(mut command: Command, input: &str) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.spawn().and_then(|mut child| {
        let sent = {
            match child.stdin.take() {
                Some(mut stdin) => stdin.write_all(input.as_bytes()),
                None => Err(std::io::Error::other("gh stdin was not piped")),
            }
        };
        let output = child.wait_with_output();
        sent.and(output)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RepoMergeSettings {
    methods: Vec<MergeMethod>,
    delete_branch_on_merge: bool,
    viewer_can_merge: bool,
    viewer_is_admin: bool,
}

/// How `gh` is found: the process PATH plus Homebrew's, unless a search path
/// replaces it (tests put a fake `gh` alone on it).
/// Only success is cached: a missing or logged-out `gh` is checked again every time.
#[derive(Default)]
pub struct Gh {
    search_path: Mutex<Option<Vec<PathBuf>>>,
    auth_check: AuthCheck,
    default_branches: Cached<String, String>,
    merge_settings: Cached<String, RepoMergeSettings>,
    default_merge_methods: Cached<String, Option<MergeMethod>>,
    viewer_logins: Cached<PathBuf, Option<String>>,
    bot_avatars: Cached<(PathBuf, String), String>,
    release_tags: Cached<String, String>,
    timeline_pages: timeline::LaterPages,
    /// Whether the last timeline query failed, so a failure is logged once, not every poll.
    timeline_refused: std::sync::atomic::AtomicBool,
}

/// Whether `gh` can be used, and if not, what to tell the user.
type AuthOutcome = (GithubAvailability, Option<String>);

/// One `gh auth status` at a time: callers that ask while a check runs wait for it and share
/// its answer instead of starting their own. The lock is only held to read or record the slot,
/// never while `gh` runs, so a hung `gh` blocks only the callers waiting for its answer.
#[derive(Default)]
struct AuthCheck {
    slot: Mutex<AuthSlot>,
    finished: Condvar,
}

#[derive(Default)]
struct AuthSlot {
    /// Bumped when the search path changes: a check started before then answers only its caller.
    generation: u64,
    /// The generation of the check that is running, if any.
    running: Option<u64>,
    /// The last outcome of the current generation and when it finished.
    last: Option<(Instant, AuthOutcome)>,
    /// When a check of the current generation last found `gh` ready. Kept with `generation`
    /// so a search path change clears it in the same step that retires the checks of the old path.
    ready_at: Option<Instant>,
}

/// Marks the check of `generation` as no longer running when dropped, and wakes its waiters:
/// on return as on unwind, so a panicking check cannot leave them waiting forever.
struct RunningCheck<'a> {
    check: &'a AuthCheck,
    generation: u64,
}

impl Drop for RunningCheck<'_> {
    fn drop(&mut self) {
        let mut slot = self.check.slot.lock_recover();
        if slot.running == Some(self.generation) {
            slot.running = None;
        }
        drop(slot);
        self.check.finished.notify_all();
    }
}

/// Values GitHub rarely changes (repository settings, the signed-in viewer), kept per key for
/// `CACHE_TTL` so repeated reads of a pull request spawn fewer `gh` processes. Only successful
/// reads are kept: a failure is asked again next time.
struct Cached<K, V>(Mutex<CacheEntries<K, V>>);

struct CacheEntries<K, V> {
    /// Bumped by every clear or removal: a read that started before then is not kept, since it
    /// may have been answered for the account or settings that were just forgotten.
    epoch: u64,
    values: HashMap<K, (Instant, V)>,
}

impl<K, V> Default for Cached<K, V> {
    fn default() -> Self {
        Self(Mutex::new(CacheEntries {
            epoch: 0,
            values: HashMap::new(),
        }))
    }
}

impl<K: Eq + std::hash::Hash + Clone, V: Clone> Cached<K, V> {
    fn get_or<E>(
        &self,
        key: &K,
        fetch: impl FnOnce() -> std::result::Result<V, E>,
    ) -> std::result::Result<V, E> {
        self.get_or_report(key, fetch).map(|(value, _)| value)
    }

    /// [`Cached::get_or`], also telling whether the value came from the cache (`true`) or was
    /// just fetched (`false`).
    fn get_or_report<E>(
        &self,
        key: &K,
        fetch: impl FnOnce() -> std::result::Result<V, E>,
    ) -> std::result::Result<(V, bool), E> {
        let started = {
            let entries = self.0.lock_recover();
            if let Some((at, value)) = entries.values.get(key)
                && at.elapsed() < CACHE_TTL
            {
                return Ok((value.clone(), true));
            }
            entries.epoch
        };
        let value = fetch()?;
        let mut entries = self.0.lock_recover();
        if entries.epoch == started {
            entries
                .values
                .insert(key.clone(), (Instant::now(), value.clone()));
        }
        Ok((value, false))
    }

    fn remove(&self, key: &K) {
        let mut entries = self.0.lock_recover();
        entries.epoch += 1;
        entries.values.remove(key);
    }

    fn clear(&self) {
        let mut entries = self.0.lock_recover();
        entries.epoch += 1;
        entries.values.clear();
    }
}

impl Gh {
    pub fn set_search_path(&self, dirs: Option<Vec<PathBuf>>) {
        *self.search_path.lock_recover() = dirs;
        {
            let mut slot = self.auth_check.slot.lock_recover();
            slot.generation += 1;
            slot.last = None;
            slot.ready_at = None;
        }
        // Callers waiting for a check of the old search path start their own.
        self.auth_check.finished.notify_all();
        self.forget_metadata();
    }

    /// Drops what was read about repositories and the signed-in viewer: after `gh` changes or
    /// logs out, the next account may see other settings.
    fn forget_metadata(&self) {
        self.default_branches.clear();
        self.merge_settings.clear();
        self.default_merge_methods.clear();
        self.viewer_logins.clear();
        self.bot_avatars.clear();
        self.release_tags.clear();
        self.timeline_pages.clear();
    }

    fn path_var(&self) -> OsString {
        let dirs = match self.search_path.lock_recover().clone() {
            Some(dirs) => dirs,
            None => {
                let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
                    .map(|p| std::env::split_paths(&p).collect())
                    .unwrap_or_default();
                if !cfg!(windows) {
                    dirs.extend(UNIX_FALLBACK_DIRS.iter().map(PathBuf::from));
                    if let Some(home) = std::env::var_os("HOME") {
                        dirs.push(PathBuf::from(home).join(".local/bin"));
                    }
                }
                for tool in ["git", "gh"] {
                    if let Some(binary) = crate::desktop_tools::resolve(tool)
                        && let Some(parent) = binary.parent()
                    {
                        dirs.push(parent.to_path_buf());
                    }
                }
                dirs
            }
        };
        std::env::join_paths(dirs).unwrap_or_default()
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> std::result::Result<String, GhError> {
        self.run_with_input(cwd, args, None)
    }

    fn run_loc(
        &self,
        loc: RepoLocation<'_>,
        args: &[&str],
    ) -> std::result::Result<String, GhError> {
        self.run_loc_with_input(loc, args, None)
    }

    fn run_loc_with_input(
        &self,
        loc: RepoLocation<'_>,
        args: &[&str],
        input: Option<&str>,
    ) -> std::result::Result<String, GhError> {
        match loc {
            RepoLocation::Local(cwd) => self.run_with_input(cwd, args, input),
            RepoLocation::Remote { cwd, slug } => {
                let (owner, repo) = validate_github_slug(slug).map_err(GhError::Failed)?;
                if args.first() == Some(&"api") {
                    let rewritten: Vec<String> = args
                        .iter()
                        .map(|arg| {
                            if arg.contains("{owner}/{repo}") {
                                arg.replace("{owner}/{repo}", slug)
                            } else if *arg == "owner={owner}" {
                                format!("owner={owner}")
                            } else if *arg == "name={repo}" {
                                format!("name={repo}")
                            } else {
                                (*arg).to_string()
                            }
                        })
                        .collect();
                    let refs: Vec<&str> = rewritten.iter().map(String::as_str).collect();
                    self.run_with_input(cwd, &refs, input)
                } else if args.first() == Some(&"repo") && args.get(1) == Some(&"view") {
                    // `gh repo view` takes `<repository>` as a positional argument, not `--repo`.
                    let mut extended: Vec<&str> = Vec::with_capacity(args.len() + 1);
                    extended.extend_from_slice(&args[..2]);
                    extended.push(slug);
                    extended.extend_from_slice(&args[2..]);
                    self.run_with_input(cwd, &extended, input)
                } else if matches!(args.first(), Some(&"issue" | &"pr" | &"repo")) {
                    let mut extended: Vec<&str> = args.to_vec();
                    extended.push("--repo");
                    extended.push(slug);
                    self.run_with_input(cwd, &extended, input)
                } else {
                    self.run_with_input(cwd, args, input)
                }
            }
        }
    }

    /// The one hardened `gh` command (ADR-0016): found on the search path, with the hardened
    /// environment and no standard input.
    fn command<S: AsRef<std::ffi::OsStr>>(
        &self,
        cwd: &Path,
        args: impl IntoIterator<Item = S>,
    ) -> std::result::Result<Command, GhError> {
        let path = self.path_var();
        let mut child_path = path.clone();
        if cfg!(windows)
            && self.search_path.lock_recover().is_some()
            && let Some(inherited_path) = std::env::var_os("PATH")
        {
            // The test shim is found through the explicit search path, but its .cmd launcher
            // needs tools such as Python from the runner's PATH. Only include directories
            // containing the tools: cargo adds every build-script output directory to PATH
            // while running tests, and cmd.exe can fail to resolve commands from a PATH that
            // long, so the launcher cannot find Python or `where`.
            let needed = std::env::split_paths(&inherited_path).filter(|dir| {
                ["python.exe", "git.exe", "cmd.exe"]
                    .iter()
                    .any(|tool| dir.join(tool).is_file())
            });
            if let Ok(needed) = std::env::join_paths(needed) {
                child_path.push(";");
                child_path.push(needed);
            }
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "the gh runner: the one hardened Command::new for gh (ADR-0016)"
        )]
        let mut command = Command::new(
            find_in(
                &path,
                std::ffi::OsStr::new("gh"),
                std::env::var_os("PATHEXT").as_deref(),
            )
            .ok_or(GhError::Missing)?,
        );
        oxide_platform::process::hide_console(&mut command);
        command
            .args(args)
            .current_dir(cwd)
            .env("PATH", &child_path)
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .envs(crate::git_command::hardening_env())
            .stdin(Stdio::null());
        Ok(command)
    }

    fn run_with_input(
        &self,
        cwd: &Path,
        args: &[&str],
        input: Option<&str>,
    ) -> std::result::Result<String, GhError> {
        // cmd.exe cannot safely carry newlines in a batch argument. gh accepts body text
        // on stdin, preserving descriptions and comments when it is installed as a shim.
        let mut args = args.to_vec();
        let body = if !cfg!(windows) || input.is_some() {
            None
        } else {
            args.iter().position(|arg| *arg == "--body").and_then(|at| {
                let body = *args.get(at + 1)?;
                if !body.contains(['\r', '\n']) {
                    return None;
                }
                args[at] = "--body-file";
                args[at + 1] = "-";
                Some(body)
            })
        };
        let mut command = self.command(cwd, args.iter())?;
        let output = match (input, body) {
            (Some(input), _) => pipe_stdin(command, input),
            (None, Some(body)) => pipe_stdin(command, body),
            (None, None) => command.output(),
        };
        let output = output.map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => GhError::Missing,
            _ => GhError::Failed(redact_url_credentials(&format!("could not run gh: {e}"))),
        })?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = if stderr.trim().is_empty() {
            String::from_utf8_lossy(&output.stdout)
        } else {
            stderr
        };
        let summarized = summarize_gh_stderr(message.trim());
        Err(GhError::Failed(redact_url_credentials(&summarized)))
    }
}

/// Strips trailing CLI help text (`USAGE`, `FLAGS`, etc.) that `gh` appends to usage errors so
/// the UI shows the actual error line instead of a full man page.
fn summarize_gh_stderr(raw: &str) -> String {
    let trimmed = raw.trim();
    let looks_like_usage_dump = trimmed.contains("\nUSAGE\n")
        || trimmed.contains("\nFLAGS\n")
        || trimmed.contains("\nINHERITED FLAGS\n")
        || trimmed.contains("\nLEARN MORE\n");
    if looks_like_usage_dump && let Some((head, _)) = trimmed.split_once("\n\n") {
        let head = head.trim();
        if !head.is_empty() {
            return head.to_string();
        }
    }
    trimmed.to_string()
}

impl Gh {
    /// Runs `gh` for binary output, reading at most `cap` bytes of it: a child that writes more
    /// is stopped and the call fails. Its standard error is not read.
    fn run_bounded(
        &self,
        cwd: &Path,
        args: &[&str],
        cap: u64,
    ) -> std::result::Result<Vec<u8>, GhError> {
        use std::io::Read;
        let failed = |what: &str| GhError::Failed(what.to_string());
        let mut command = self.command(cwd, args)?;
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => GhError::Missing,
            _ => GhError::Failed(redact_url_credentials(&format!("could not run gh: {e}"))),
        })?;
        let mut out = Vec::new();
        let read = match child.stdout.take() {
            Some(stdout) => stdout.take(cap + 1).read_to_end(&mut out).map(drop),
            None => Err(std::io::Error::other("gh stdout was not piped")),
        };
        let too_large = out.len() as u64 > cap;
        if too_large {
            oxide_platform::diag::best_effort("stopping gh", child.kill());
        }
        let status = child.wait().map_err(|_| failed("gh did not finish"))?;
        if too_large {
            return Err(failed("gh wrote more than Oxide reads"));
        }
        read.map_err(|_| failed("could not read gh's output"))?;
        if !status.success() {
            return Err(failed("gh failed"));
        }
        Ok(out)
    }

    /// Whether `gh` can be used, and if not, what to tell the user.
    fn availability(&self, cwd: &Path) -> AuthOutcome {
        self.availability_checked_by(|| match self.run(cwd, &["auth", "status"]) {
            Ok(_) => (GithubAvailability::Ready, None),
            Err(GhError::Missing) => (GithubAvailability::Missing, Some(INSTALL_GUIDANCE.into())),
            Err(GhError::Failed(_)) => (GithubAvailability::LoggedOut, Some(LOGIN_GUIDANCE.into())),
        })
    }

    /// [`Gh::availability`] with the `gh auth status` run given, so tests can drive it.
    fn availability_checked_by(&self, check_auth: impl FnOnce() -> AuthOutcome) -> AuthOutcome {
        let check = &self.auth_check;
        let mut slot = check.slot.lock_recover();
        if slot.ready_at.is_some_and(|at| at.elapsed() < CACHE_TTL) {
            return (GithubAvailability::Ready, None);
        }
        let asked = Instant::now();
        let generation = loop {
            // A check that finished after this caller asked answers it too. An older failure
            // does not: logging in must be noticed on the next ask.
            if let Some((finished, outcome)) = slot.last.as_ref()
                && *finished >= asked
            {
                return outcome.clone();
            }
            if slot.running != Some(slot.generation) {
                break slot.generation;
            }
            slot = check
                .finished
                .wait(slot)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        };
        slot.running = Some(generation);
        drop(slot);
        // Frees the slot and wakes the waiters even if the check unwinds.
        let _running = RunningCheck { check, generation };
        let outcome = check_auth();
        let mut slot = check.slot.lock_recover();
        if slot.generation == generation {
            if outcome.0 == GithubAvailability::Ready {
                slot.ready_at = Some(Instant::now());
            } else {
                self.forget_metadata();
            }
            slot.last = Some((Instant::now(), outcome.clone()));
        }
        drop(slot);
        outcome
    }

    fn require_ready(&self, cwd: &Path) -> Result<()> {
        match self.availability(cwd) {
            (GithubAvailability::Ready, _) => Ok(()),
            (_, guidance) => Err(Error::Github(guidance.unwrap_or_default())),
        }
    }

    fn default_branch(&self, loc: RepoLocation<'_>) -> Result<String> {
        self.default_branches.get_or(&loc.cache_key(), || {
            let json =
                self.run_loc(loc, &["repo", "view", "--json", REPO_DEFAULT_BRANCH_FIELDS])?;
            let value: serde_json::Value = parse(&json)?;
            value["defaultBranchRef"]["name"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| Error::Github("GitHub did not report a default branch.".into()))
        })
    }

    /// The pull request numbered `number`.
    fn pull_request(&self, loc: RepoLocation<'_>, number: u32) -> Result<PullRequest> {
        let number = number.to_string();
        let json = self.run_loc(loc, &["pr", "view", &number, "--json", PR_FIELDS])?;
        Ok(pull_request_from(&parse(&json)?))
    }
}

const PR_FIELDS: &str = "number,title,url,state,isDraft,baseRefName,headRefName,isCrossRepository,author,createdAt,mergedAt";

/// Added to [`PR_FIELDS`] for the pull request list, so a row can show CI, conflicts and review.
const PR_LIST_EXTRA_FIELDS: &str = "mergeable,mergeStateStatus,reviewDecision,statusCheckRollup";

/// Added to [`PR_FIELDS`] when one pull request is opened. Every `--json` field set is listed in
/// docs/contracts.md, and a test fails until it names them.
const PR_DETAIL_EXTRA_FIELDS: &str = "body,comments,reviews,latestReviews,reviewRequests,assignees,labels,additions,deletions,changedFiles,mergeable,mergeStateStatus,reviewDecision,statusCheckRollup";

/// The merge settings of the repository `gh repo view` resolves from the checkout.
const REPO_SETTINGS_FIELDS: &str =
    "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed,deleteBranchOnMerge,viewerPermission";

/// The people and labels a pull request or an issue can be given, and the repository's name.
const REPO_PEOPLE_FIELDS: &str = "assignableUsers,labels,nameWithOwner";

/// What the repository picker shows for each repository of the user.
const REPO_LIST_FIELDS: &str = "nameWithOwner,description,isPrivate";

/// `gh repo view --json` field for the default branch name.
const REPO_DEFAULT_BRANCH_FIELDS: &str = "defaultBranchRef";

/// Most pull requests the list shows.
const MAX_LISTED: &str = "100";

fn text(value: &serde_json::Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn pull_request_from(v: &serde_json::Value) -> PullRequest {
    PullRequest {
        number: v["number"].as_u64().unwrap_or(0) as u32,
        title: text(&v["title"]),
        url: text(&v["url"]),
        draft: v["isDraft"].as_bool().unwrap_or(false),
        base: text(&v["baseRefName"]),
        head: text(&v["headRefName"]),
        cross_repository: v["isCrossRepository"].as_bool().unwrap_or(false),
        author: text(&v["author"]["login"]),
        created_at: text(&v["createdAt"]),
        status: v.get("mergeStateStatus").map(|_| PullRequestListStatus {
            checks: v["statusCheckRollup"]
                .as_array()
                .map(|a| a.iter().map(check_from).collect())
                .unwrap_or_default(),
            merge_state: merge_state_from(v),
            review_decision: review_decision_from(v),
            viewer_is_admin: false,
        }),
    }
}

fn review_decision_from(v: &serde_json::Value) -> Option<ReviewDecision> {
    match v["reviewDecision"].as_str() {
        Some("APPROVED") => Some(ReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
        _ => None,
    }
}

fn phase_from(v: &serde_json::Value) -> PullRequestPhase {
    match v["state"].as_str() {
        Some("MERGED") => PullRequestPhase::Merged,
        Some("CLOSED") => PullRequestPhase::Closed,
        _ if v["isDraft"].as_bool() == Some(true) => PullRequestPhase::Draft,
        _ => PullRequestPhase::Open,
    }
}

fn merge_state_from(v: &serde_json::Value) -> MergeState {
    if v["mergeable"].as_str() == Some("CONFLICTING") {
        return MergeState::Conflicting;
    }
    match v["mergeStateStatus"].as_str() {
        Some("DIRTY") => MergeState::Conflicting,
        Some("BEHIND") => MergeState::Behind,
        Some("BLOCKED") => MergeState::Blocked,
        Some("UNSTABLE") => MergeState::Unstable,
        Some("CLEAN" | "HAS_HOOKS") => MergeState::Clean,
        _ => MergeState::Unknown,
    }
}

fn review_state_from(state: Option<&str>) -> Option<ReviewState> {
    match state? {
        "APPROVED" => Some(ReviewState::Approved),
        "CHANGES_REQUESTED" => Some(ReviewState::ChangesRequested),
        "COMMENTED" => Some(ReviewState::Commented),
        "DISMISSED" => Some(ReviewState::Dismissed),
        _ => None,
    }
}

/// People asked for a review, and the latest verdict of those who gave one.
fn reviewers_from(v: &serde_json::Value) -> Vec<PullRequestReviewer> {
    let list = |key: &str| v[key].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut reviewers: Vec<PullRequestReviewer> = Vec::new();
    for review in list("latestReviews") {
        if let Some(state) = review_state_from(review["state"].as_str()) {
            reviewers.push(PullRequestReviewer {
                login: text(&review["author"]["login"]),
                state,
            });
        }
    }
    for request in list("reviewRequests") {
        // A user has a `login`, a team a `name`.
        let login = request["login"]
            .as_str()
            .or_else(|| request["name"].as_str())
            .unwrap_or_default()
            .to_string();
        // A new request overrides the earlier verdict of the same person.
        reviewers.retain(|r| r.login != login);
        reviewers.push(PullRequestReviewer {
            login,
            state: ReviewState::Requested,
        });
    }
    reviewers
}

fn labels_from(value: &serde_json::Value) -> Vec<PullRequestLabel> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| PullRequestLabel {
            name: text(&l["name"]),
            color: text(&l["color"]),
        })
        .collect()
}

/// The conversation `gh pr view` or `gh issue view` tells on its own: comments and reviews,
/// oldest first.
fn fallback_timeline(v: &serde_json::Value) -> Vec<TimelineItem> {
    let list = |key: &str| v[key].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut items: Vec<TimelineItem> = list("comments")
        .iter()
        .map(|c| {
            TimelineItem::Comment(TimelineComment {
                id: text(&c["id"]),
                author: text(&c["author"]["login"]),
                body: text(&c["body"]),
                created_at: text(&c["createdAt"]),
                reactions: None,
            })
        })
        .collect();
    for review in list("reviews") {
        let Some(state) = review_state_from(review["state"].as_str()) else {
            continue;
        };
        let body = text(&review["body"]);
        if body.trim().is_empty() && state == ReviewState::Commented {
            continue;
        }
        items.push(TimelineItem::Review(TimelineReview {
            id: text(&review["id"]),
            author: text(&review["author"]["login"]),
            body,
            created_at: text(&review["submittedAt"]),
            state,
            reactions: None,
        }));
    }
    let at = |item: &TimelineItem| match item {
        TimelineItem::Comment(c) => c.created_at.clone(),
        TimelineItem::Review(r) => r.created_at.clone(),
        _ => String::new(),
    };
    items.sort_by_key(at);
    items
}

/// A check run or a commit status, as `statusCheckRollup` lists them.
fn check_from(v: &serde_json::Value) -> PullRequestCheck {
    let is_status = v["__typename"].as_str() == Some("StatusContext");
    let state = if is_status {
        match v["state"].as_str() {
            Some("SUCCESS") => CheckState::Success,
            Some("PENDING" | "EXPECTED") => CheckState::Pending,
            _ => CheckState::Failure,
        }
    } else {
        let conclusion = v["conclusion"].as_str().filter(|s| !s.is_empty());
        // GitHub's statusCheckRollup can report `status: "IN_PROGRESS"` alongside a populated
        // `conclusion` (e.g. "SUCCESS") when a check finishes; trust the conclusion if present.
        if v["status"].as_str() != Some("COMPLETED") && conclusion.is_none() {
            CheckState::Pending
        } else {
            match conclusion {
                Some("SUCCESS") => CheckState::Success,
                Some("NEUTRAL") => CheckState::Neutral,
                Some("SKIPPED") => CheckState::Skipped,
                _ => CheckState::Failure,
            }
        }
    };
    // A pending check is waiting for a runner unless GitHub already reports it executing.
    let queued = if state != CheckState::Pending {
        false
    } else if is_status {
        true
    } else {
        v["status"].as_str() != Some("IN_PROGRESS")
    };
    PullRequestCheck {
        // Check runs have a `name`, commit statuses a `context`.
        name: v["name"]
            .as_str()
            .or_else(|| v["context"].as_str())
            .unwrap_or_default()
            .to_string(),
        state,
        queued,
        // Check runs have a `detailsUrl`, commit statuses a `targetUrl`.
        url: v["detailsUrl"]
            .as_str()
            .or_else(|| v["targetUrl"].as_str())
            .filter(|url| url.starts_with("https://"))
            .map(str::to_string),
        required: false,
        timed_out: !is_status && v["conclusion"].as_str() == Some("TIMED_OUT"),
        run_id: v["detailsUrl"]
            .as_str()
            .filter(|_| !is_status)
            .and_then(workflow_run_id),
    }
}

/// The workflow run in the address of one of its jobs,
/// `https://github.com/<owner>/<repo>/actions/runs/<run>/job/<job>`.
fn workflow_run_id(url: &str) -> Option<u64> {
    let (_, rest) = url.split_once("/actions/runs/")?;
    rest.split('/').next()?.parse().ok()
}

/// Whether a failure annotation of a GitHub Actions job says that time ran out. The conclusion
/// does not tell: a job no runner picked up is `CANCELLED`, like one a newer push replaced, and a
/// step over its limit is a plain `FAILURE`. Whole phrases of GitHub's own, at the start of the
/// message, so that a test's output about a timeout does not count.
fn says_time_ran_out(message: &str) -> bool {
    message.starts_with("The job was not acquired by Runner")
        || (message.starts_with("The action") && message.contains("has timed out"))
        || (message.starts_with("The job")
            && message.contains("has exceeded the maximum execution time"))
}

impl From<GhError> for Error {
    fn from(e: GhError) -> Self {
        match e {
            GhError::Missing => Error::Github(INSTALL_GUIDANCE.into()),
            GhError::Failed(message) => Error::Github(redact_url_credentials(&message)),
        }
    }
}

fn parse(json: &str) -> Result<serde_json::Value> {
    serde_json::from_str(json).map_err(|e| Error::Github(format!("unexpected gh output: {e}")))
}

/// Branches that exist in the GitHub repository, including pages beyond the first.
/// Local-only branches cannot receive a pull request.
pub(crate) fn pull_request_base_branches(gh: &Gh, loc: RepoLocation<'_>) -> Result<Vec<String>> {
    gh.require_ready(loc.cwd())?;
    let names = gh.run_loc(
        loc,
        &[
            "api",
            "repos/{owner}/{repo}/branches?per_page=100",
            "--paginate",
            "--jq",
            ".[].name",
        ],
    )?;
    let mut branches: Vec<String> = names
        .lines()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    branches.sort();
    branches.dedup();
    Ok(branches)
}

/// Title and body from the commits the head adds to the default branch: a
/// lone commit's own message, or the branch's name over a list of subjects.
/// The head is `head` when given (validated: an existing local branch, not a main one),
/// else the checked-out branch unless it is a main one, else the most recently committed
/// local branch that is not.
pub fn pull_request_draft(gh: &Gh, cwd: &Path, head: Option<&str>) -> Result<PullRequestDraft> {
    let chosen = head.map(|head| pull_request_head(cwd, head)).transpose()?;
    gh.require_ready(cwd)?;
    let heads: Vec<String> = git::local_branches(cwd)?
        .into_iter()
        .filter(|branch| !git::is_protected(branch))
        .collect();
    let head = match chosen {
        Some(head) => head,
        None => default_head(cwd, &heads)?,
    };
    let base = gh.default_branch(RepoLocation::Local(cwd))?;
    let tip = format!("refs/heads/{head}");
    let range = match git::base_reference(cwd, &base) {
        Some(reference) => format!("{reference}..{tip}"),
        None => tip,
    };
    let max = format!("--max-count={MAX_PREFILL_COMMITS}");
    let log = git::run(
        cwd,
        &["log", "--reverse", &max, "--format=%s%x1f%b%x1e", &range],
    )?;
    let commits: Vec<(&str, &str)> = log
        .split('\x1e')
        .filter(|record| !record.trim().is_empty())
        .map(|record| {
            let (subject, body) = record.split_once('\x1f').unwrap_or((record, ""));
            (subject.trim(), body.trim())
        })
        .collect();
    let (title, body) = match commits.as_slice() {
        [] => (humanize(&head), String::new()),
        [(subject, body)] => (subject.to_string(), body.to_string()),
        many => (
            humanize(&head),
            many.iter()
                .map(|(subject, _)| format!("- {subject}"))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    };
    let readiness = readiness_of(gh, cwd, &head, &base);
    Ok(PullRequestDraft {
        title,
        body,
        base,
        protected: git::is_protected(&head),
        head,
        readiness,
        heads,
    })
}

/// The head a draft starts with: the checked-out branch unless it is a main one, else the
/// most recently committed of `heads` (the local branches that are not main ones), else
/// the checked-out main branch, which the draft reports as protected.
fn default_head(cwd: &Path, heads: &[String]) -> Result<String> {
    let current = git::current_branch(cwd)?;
    current
        .clone()
        .filter(|branch| !git::is_protected(branch))
        .or_else(|| heads.first().cloned())
        .or(current)
        .ok_or_else(|| Error::Github("HEAD is detached; switch to a branch first.".into()))
}

/// A head branch from the UI: a valid name (ADR-0016) of an existing local branch
/// that is not a main branch.
fn pull_request_head(cwd: &Path, head: &str) -> Result<String> {
    let head = git::existing_local_branch(cwd, head)?;
    if git::is_protected(&head) {
        return Err(Error::Github(format!(
            "`{head}` is a main branch; choose another branch to open a pull request from."
        )));
    }
    Ok(head)
}

/// What opening a pull request of the local branch `head` into `base` would do. Both are
/// validated as branch names and `head` must be an existing local branch. Starts `git`, and
/// `gh` for the pull request already open between them.
pub fn pull_request_readiness(
    gh: &Gh,
    cwd: &Path,
    head: &str,
    base: &str,
) -> Result<PullRequestReadiness> {
    let base = git::valid_branch_name(base)?;
    let head = git::existing_local_branch(cwd, head)?;
    Ok(readiness_of(gh, cwd, &head, base))
}

/// [`pull_request_readiness`] of two names already validated.
fn readiness_of(gh: &Gh, cwd: &Path, head: &str, base: &str) -> PullRequestReadiness {
    PullRequestReadiness {
        commits_beyond: git::commits_beyond(cwd, head, base),
        needs_push: git::needs_push(cwd, head),
        open_pull_request: open_pull_request(gh, cwd, head, base).unwrap_or_default(),
    }
}

/// The open pull request of this repository's `head` into `base`.
fn open_pull_request(gh: &Gh, cwd: &Path, head: &str, base: &str) -> Result<Option<PullRequest>> {
    gh.require_ready(cwd)?;
    let args = [
        "pr", "list", "--head", head, "--base", base, "--state", "open", "--json", PR_FIELDS,
    ];
    let rows = parse(&gh.run(cwd, &args)?)?;
    Ok(rows
        .as_array()
        .into_iter()
        .flatten()
        .map(pull_request_from)
        .find(|pr| !pr.cross_repository))
}

/// `add-pr-surface` → `Add pr surface`.
fn humanize(branch: &str) -> String {
    let words = branch
        .rsplit('/')
        .next()
        .unwrap_or(branch)
        .replace(['-', '_'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Pushes the head branch if GitHub has not seen all of it, without checking it out, then
/// opens the pull request. The caller holds the checkout's Git lock.
pub fn create_pull_request(gh: &Gh, cwd: &Path, input: &PullRequestInput) -> Result<PullRequest> {
    gh.require_ready(cwd)?;
    // The head reaches Git and `gh` as an argument (ADR-0016).
    let branch = pull_request_head(cwd, &input.head)?;
    let title = input.title.trim();
    if title.is_empty() {
        return Err(Error::Github("Write a pull request title.".into()));
    }
    let base = input.base.trim();
    if base.is_empty() || base == branch {
        return Err(Error::Github(
            "Choose a base branch other than the head.".into(),
        ));
    }
    // The base reaches Git and `gh` as an argument (ADR-0016).
    let base = git::valid_branch_name(base)?;
    if git::commits_beyond(cwd, &branch, base) == Some(0) {
        return Err(Error::Github(format!(
            "`{branch}` has no commits beyond `{base}`, so there is nothing to compare. Commit your changes first."
        )));
    }
    git::push_branch_if_needed(cwd, &branch)?;
    let mut args = vec![
        "pr",
        "create",
        "--title",
        title,
        "--body",
        &input.body,
        "--base",
        base,
        "--head",
        &branch,
    ];
    if input.draft {
        args.push("--draft");
    }
    let url = gh.run(cwd, &args)?;
    // `gh pr create` prints the new pull request's URL; read it back by number, since the
    // head need not be the checked-out branch.
    let number = url
        .lines()
        .rev()
        .find_map(|line| line.trim().rsplit_once("/pull/"))
        .and_then(|(_, number)| number.parse::<u32>().ok())
        .ok_or_else(|| {
            Error::Github("The pull request was created but could not be read.".into())
        })?;
    // It exists from here on: an error would make the user create it again.
    Ok(gh
        .pull_request(RepoLocation::Local(cwd), number)
        .unwrap_or_else(|_| PullRequest {
            number,
            title: title.to_string(),
            url: url.trim().to_string(),
            draft: input.draft,
            base: base.to_string(),
            head: branch.clone(),
            cross_repository: false,
            author: viewer_login(gh, cwd).unwrap_or_default(),
            created_at: String::new(),
            status: None,
        }))
}

/// Gives the just created pull request `number` the people and labels of `input`, and returns
/// what GitHub refused. One call sets them all; only when it fails is each asked for alone, so
/// one refusal does not cost the others.
pub(crate) fn apply_new_pull_request_settings(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    input: &PullRequestInput,
) -> Vec<UnsetPullRequestSetting> {
    let all = PullRequestEdit {
        add_reviewers: input.reviewers.clone(),
        add_assignees: input.assignees.clone(),
        add_labels: input.labels.clone(),
        ..Default::default()
    };
    if edit_pull_request(gh, loc, number, &all).is_ok() {
        return Vec::new();
    }
    [
        (
            PullRequestSetting::Reviewers,
            PullRequestEdit {
                add_reviewers: all.add_reviewers,
                ..Default::default()
            },
        ),
        (
            PullRequestSetting::Assignees,
            PullRequestEdit {
                add_assignees: all.add_assignees,
                ..Default::default()
            },
        ),
        (
            PullRequestSetting::Labels,
            PullRequestEdit {
                add_labels: all.add_labels,
                ..Default::default()
            },
        ),
    ]
    .into_iter()
    .filter_map(|(setting, edit)| {
        let refused = edit_pull_request(gh, loc, number, &edit).err()?;
        Some(UnsetPullRequestSetting {
            setting,
            reason: refused.to_string(),
        })
    })
    .collect()
}

/// The words of a search, keeping a quoted phrase (`label:"good first issue"`) together.
fn search_terms(search: &str) -> Vec<&str> {
    let mut quoted = false;
    search
        .split(|c: char| {
            quoted ^= c == '"';
            c.is_whitespace() && !quoted
        })
        .filter(|term| !term.is_empty())
        .collect()
}

/// A GitHub qualifier such as `label:bug` or `-no:assignee`; `chore(ci):` is title text.
fn is_qualifier(term: &str) -> bool {
    term.split_once(':').is_some_and(|(key, value)| {
        let key = key.strip_prefix('-').unwrap_or(key);
        !key.is_empty()
            && !value.is_empty()
            && key.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
    })
}

/// Every word is part of the title, or is the row's number, ignoring case.
fn matches_words(row: &serde_json::Value, words: &[&str]) -> bool {
    let title = row["title"].as_str().unwrap_or_default().to_lowercase();
    let number = row["number"].as_u64().unwrap_or_default().to_string();
    words.iter().all(|word| {
        let word = word.replace('"', "").to_lowercase();
        title.contains(&word) || word.strip_prefix('#').unwrap_or(&word) == number
    })
}

/// The rows of a `gh` list that answer `search`. GitHub's own search matches whole words in
/// bodies and comments, so it only gets the qualifiers, and plain words are matched here
/// against what a row shows. `list` takes the query handed to GitHub, if any.
fn search_rows(
    search: &str,
    list: impl Fn(Option<&str>) -> Result<serde_json::Value>,
) -> Result<Vec<serde_json::Value>> {
    let rows = |query: &str| -> Result<Vec<serde_json::Value>> {
        let query = (!query.is_empty()).then_some(query);
        Ok(list(query)?.as_array().cloned().unwrap_or_default())
    };
    let (qualifiers, words): (Vec<_>, Vec<_>) = search_terms(search)
        .into_iter()
        .partition(|term| is_qualifier(term));
    // `in:body` and the like ask GitHub to look beyond the title: leave all of it to GitHub.
    if qualifiers.iter().any(|q| q.starts_with("in:")) {
        return rows(search.trim());
    }
    let qualifiers = qualifiers.join(" ");
    let mut found = rows(&qualifiers)?;
    if words.is_empty() {
        return Ok(found);
    }
    // A full list leaves older rows out: ask GitHub for those, by whole words. A number is
    // not part of a title, so it is not limited to titles.
    if found.len().to_string() == MAX_LISTED {
        let by_number = words
            .iter()
            .any(|w| w.trim_start_matches('#').parse::<u32>().is_ok());
        let mut query = format!("{qualifiers} {}", words.join(" "));
        if !by_number {
            query.push_str(" in:title");
        }
        // The extra rows are a bonus: when this query fails the listed ones still answer.
        for row in rows(query.trim()).unwrap_or_default() {
            if !found.iter().any(|known| known["number"] == row["number"]) {
                found.push(row);
            }
        }
    }
    found.retain(|row| matches_words(row, &words));
    Ok(found)
}

/// The search qualifier of [`PullRequestFilter::ReviewRequested`]: `gh pr list` has no flag for it.
const REVIEW_REQUESTED: &str = "review-requested:@me";

/// Open pull requests of the repository that `filter` keeps, narrowed by a search (see
/// [`search_rows`]).
pub(crate) fn list_pull_requests(
    gh: &Gh,
    loc: RepoLocation<'_>,
    filter: PullRequestFilter,
    search: &str,
) -> Result<Vec<PullRequest>> {
    gh.require_ready(loc.cwd())?;
    let fields = format!("{PR_FIELDS},{PR_LIST_EXTRA_FIELDS}");
    let mut args = vec![
        "pr", "list", "--state", "open", "--limit", MAX_LISTED, "--json", &fields,
    ];
    if filter == PullRequestFilter::Mine {
        args.extend(["--author", "@me"]);
    }
    let list = search_rows(search, |query| {
        let mut query = query.unwrap_or_default().to_string();
        if filter == PullRequestFilter::ReviewRequested {
            // GitHub reads `OR` last: the parentheses keep the filter on both of its sides.
            if query.split_whitespace().any(|word| word == "OR") {
                query = format!("({query})");
            }
            query = format!("{REVIEW_REQUESTED} {query}").trim_end().to_string();
        }
        let mut args = args.clone();
        if !query.is_empty() {
            args.extend(["--search", &query]);
        }
        // On a large repository GitHub can time out computing CI and conflicts for 100 pull
        // requests; the list then comes without them rather than not at all.
        match gh.run_loc(loc, &args) {
            Ok(out) => parse(&out),
            Err(_) => {
                let args = args
                    .iter()
                    .map(|a| if *a == fields { PR_FIELDS } else { a })
                    .collect::<Vec<_>>();
                parse(&gh.run_loc(loc, &args)?)
            }
        }
    })?;
    // The settings are cached per checkout; when they cannot be read the viewer counts as a non-admin.
    let viewer_is_admin = merge_settings(gh, loc).is_ok_and(|s| s.viewer_is_admin);
    Ok(list
        .iter()
        .map(|v| {
            let mut pr = pull_request_from(v);
            if let Some(status) = pr.status.as_mut() {
                status.viewer_is_admin = viewer_is_admin;
            }
            pr
        })
        .collect())
}

/// The value of a scoped thread, re-raising its panic on the caller.
fn join<T>(handle: std::thread::ScopedJoinHandle<'_, T>) -> T {
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// One pull request with its description, checks, conversation, the merge
/// methods the repository allows and its changed-file count. A `poll` reads only the first page
/// of the Activity Timeline (see [`timeline::timeline`]).
pub(crate) fn pull_request_detail(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    poll: bool,
) -> Result<PullRequestDetail> {
    gh.require_ready(loc.cwd())?;
    let n = number.to_string();
    let fields = format!("{PR_FIELDS},{PR_DETAIL_EXTRA_FIELDS}");
    // Independent round trips to GitHub: run them side by side.
    let (view, settings, default_method, viewer, required, timeline) =
        std::thread::scope(|scope| {
            let required = scope.spawn(|| required_check_names(gh, loc, number));
            let timeline =
                scope.spawn(|| timeline::timeline(gh, loc, Subject::PullRequest, number, poll));
            let settings = scope.spawn(|| merge_settings(gh, loc));
            let default_method = scope.spawn(|| viewer_default_merge_method(gh, loc));
            let viewer = scope.spawn(|| viewer_login(gh, loc.cwd()));
            let view = gh.run_loc(loc, &["pr", "view", &n, "--json", &fields]);
            (
                view,
                join(settings),
                join(default_method),
                join(viewer),
                join(required),
                join(timeline),
            )
        });
    let v = parse(&view?)?;
    let RepoMergeSettings {
        methods: merge_methods,
        delete_branch_on_merge,
        viewer_can_merge,
        viewer_is_admin,
    } = settings?;

    let mut pull_request = pull_request_from(&v);
    // The detail carries its own checks and admin flag; the list status is for list rows only.
    pull_request.status = None;
    let list = |key: &str| v[key].as_array().map(Vec::as_slice).unwrap_or_default();
    let Timeline {
        node_id,
        reactions,
        mut items,
        signed_images,
        truncated,
        ..
    } = timeline.unwrap_or_default();
    timeline::merge_conversation(&mut items, fallback_timeline(&v));
    let phase = phase_from(&v);
    let mut checks: Vec<PullRequestCheck> = list("statusCheckRollup")
        .iter()
        .map(|v| {
            let mut check = check_from(v);
            check.required = required.contains(&check.name);
            check
        })
        .collect();
    // Asked only when it matters: most answers have no failed workflow job.
    let failed = |c: &PullRequestCheck| c.state == CheckState::Failure && c.run_id.is_some();
    if matches!(phase, PullRequestPhase::Open | PullRequestPhase::Draft)
        && checks.iter().any(failed)
    {
        let timed_out = timed_out_check_urls(gh, loc, number);
        for check in checks.iter_mut().filter(|c| failed(c)) {
            check.timed_out |= check
                .url
                .as_ref()
                .is_some_and(|url| timed_out.contains(url));
        }
    }
    Ok(PullRequestDetail {
        phase,
        body: text(&v["body"]),
        checks,
        merge_state: merge_state_from(&v),
        review_decision: match v["reviewDecision"].as_str() {
            Some("APPROVED") => Some(ReviewDecision::Approved),
            Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
            _ => None,
        },
        reviewers: reviewers_from(&v),
        assignees: list("assignees")
            .iter()
            .map(|a| text(&a["login"]))
            .collect(),
        labels: labels_from(&v["labels"]),
        additions: v["additions"].as_u64().unwrap_or(0) as u32,
        deletions: v["deletions"].as_u64().unwrap_or(0) as u32,
        viewer: viewer.unwrap_or_default(),
        default_merge_method: default_method.filter(|m| merge_methods.contains(m)),
        merge_methods,
        delete_branch_on_merge,
        viewer_can_merge,
        viewer_is_admin,
        changed_files: v["changedFiles"].as_u64().unwrap_or(0) as u32,
        pull_request,
        node_id,
        timeline: items,
        timeline_truncated: truncated,
        reactions,
        signed_images,
    })
}

/// The names of the checks branch protection requires of this pull request, from the latest
/// commit's rollup. Empty when GitHub does not say, so every check then counts.
fn required_check_names(gh: &Gh, loc: RepoLocation<'_>, number: u32) -> Vec<String> {
    let query = "query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){\
        pullRequest(number:$number){commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){nodes{\
        __typename ... on CheckRun{name isRequired(pullRequestNumber:$number)} \
        ... on StatusContext{context isRequired(pullRequestNumber:$number)}}}}}}}}}}";
    let jq = ".data.repository.pullRequest.commits.nodes[].commit.statusCheckRollup.contexts.nodes[] \
        | select(.isRequired) | .name // .context";
    let number = format!("number={number}");
    let query = format!("query={query}");
    gh.run_loc(
        loc,
        &[
            "api",
            "graphql",
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-F",
            &number,
            "-f",
            &query,
            "--jq",
            jq,
        ],
    )
    .map(|out| out.lines().map(str::to_string).collect())
    .unwrap_or_default()
}

/// The addresses of the latest commit's failed checks whose annotations say that time ran out.
/// Empty when GitHub does not say, so they then read as plain failures.
fn timed_out_check_urls(gh: &Gh, loc: RepoLocation<'_>, number: u32) -> Vec<String> {
    let query = "query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){\
        pullRequest(number:$number){commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){nodes{\
        ... on CheckRun{detailsUrl annotations(first:50){nodes{annotationLevel message}}}}}}}}}}}}";
    let jq = ".data.repository.pullRequest.commits.nodes[].commit.statusCheckRollup.contexts.nodes[] \
        | select(.detailsUrl) | {url: .detailsUrl, messages: [.annotations.nodes[]? \
        | select(.annotationLevel == \"FAILURE\") | .message]} | select(.messages | length > 0)";
    let number = format!("number={number}");
    let query = format!("query={query}");
    let Ok(out) = gh.run_loc(
        loc,
        &[
            "api",
            "graphql",
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-F",
            &number,
            "-f",
            &query,
            "--jq",
            jq,
        ],
    ) else {
        return Vec::new();
    };
    out.lines()
        .filter_map(|line| parse(line).ok())
        .filter(|check| {
            check["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str())
                .any(says_time_ran_out)
        })
        .map(|check| text(&check["url"]))
        .collect()
}

/// The method the web merge box preselects for the signed-in user, if GitHub says.
fn viewer_default_merge_method(gh: &Gh, loc: RepoLocation<'_>) -> Option<MergeMethod> {
    gh.default_merge_methods
        .get_or(&loc.cache_key(), || {
            read_viewer_default_merge_method(gh, loc)
        })
        .ok()?
}

fn read_viewer_default_merge_method(
    gh: &Gh,
    loc: RepoLocation<'_>,
) -> std::result::Result<Option<MergeMethod>, GhError> {
    let out = gh
        .run_loc(
            loc,
            &[
                "api",
                "graphql",
                "-F",
                "owner={owner}",
                "-F",
                "name={repo}",
                "-f",
                "query=query($owner:String!,$name:String!){repository(owner:$owner,name:$name){viewerDefaultMergeMethod}}",
                "--jq",
                ".data.repository.viewerDefaultMergeMethod",
            ],
        )?;
    Ok(match out.trim() {
        "MERGE" => Some(MergeMethod::Merge),
        "SQUASH" => Some(MergeMethod::Squash),
        "REBASE" => Some(MergeMethod::Rebase),
        _ => None,
    })
}

fn viewer_login(gh: &Gh, cwd: &Path) -> Option<String> {
    gh.viewer_logins
        .get_or(&cwd.to_path_buf(), || {
            let out = gh.run(cwd, &["api", "user", "--jq", ".login"])?;
            Ok::<_, GhError>(Some(out.trim().to_string()).filter(|login| !login.is_empty()))
        })
        .ok()?
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AvatarIdentity {
    User(String),
    Bot(String),
}

fn is_valid_login_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn parse_avatar_identity(login: &str) -> Option<AvatarIdentity> {
    let trimmed = login.trim();
    if let Some(slug) = trimmed.strip_prefix("app/") {
        return is_valid_login_segment(slug).then(|| AvatarIdentity::Bot(slug.to_string()));
    }
    if let Some(slug) = trimmed.strip_suffix("[bot]") {
        return is_valid_login_segment(slug).then(|| AvatarIdentity::Bot(slug.to_string()));
    }
    is_valid_login_segment(trimmed).then(|| AvatarIdentity::User(trimmed.to_string()))
}

fn append_avatar_size(base_url: &str, size_px: u32) -> String {
    let sep = if base_url.contains('?') { '&' } else { '?' };
    format!("{base_url}{sep}size={}", size_px.saturating_mul(2).max(32))
}

fn resolve_avatar_url(gh: &Gh, cwd: &Path, login: &str, size_px: u32) -> Result<String> {
    let identity = parse_avatar_identity(login)
        .ok_or_else(|| Error::Github(format!("invalid GitHub login: {login}")))?;
    match identity {
        AvatarIdentity::User(clean) => Ok(append_avatar_size(
            &format!("https://avatars.githubusercontent.com/{clean}"),
            size_px,
        )),
        AvatarIdentity::Bot(slug) => {
            gh.require_ready(cwd)?;
            let base = gh
                .bot_avatars
                .get_or(&(cwd.to_path_buf(), slug.clone()), || {
                    let endpoint = format!("users/{slug}%5Bbot%5D");
                    let out = gh.run(cwd, &["api", &endpoint, "--jq", ".avatar_url"])?;
                    let resolved = out.trim().to_string();
                    if resolved.is_empty() {
                        return Err(GhError::Failed(format!(
                            "empty avatar_url for bot {slug}[bot]"
                        )));
                    }
                    Ok::<_, GhError>(resolved)
                })?;
            Ok(append_avatar_size(&base, size_px))
        }
    }
}

/// Fetches a GitHub user or GitHub App bot (`app/<slug>` or `<slug>[bot]`) avatar as a `data:`
/// URL. Bot logins are resolved via `gh api users/<slug>%5Bbot%5D` so GitHub Apps resolve to
/// their app icon instead of colliding with an unrelated user account sharing the slug.
pub fn fetch_github_avatar(gh: &Gh, cwd: &Path, login: &str, size_px: u32) -> Result<String> {
    let url = resolve_avatar_url(gh, cwd, login, size_px)?;
    fetch_github_image(gh, cwd, &url)
}

/// The most a release tag answer may hold: Git refuses far shorter names on most systems.
const MAX_RELEASE_TAG_BYTES: u64 = 1024;

/// The tag of the latest published release of `slug` (`owner/repo`) on github.com, read through
/// `gh api repos/<owner>/<repo>/releases/latest`. Drafts and pre-releases never count.
pub(crate) fn latest_release_tag(gh: &Gh, cwd: &Path, slug: &str) -> Result<String> {
    let (owner, repo) = validate_github_slug(slug).map_err(Error::Github)?;
    // GitHub's own limits; the names come from a file nobody vetted.
    if owner.len() > 39 || repo.len() > 100 {
        return Err(Error::Github("The repository name is too long.".into()));
    }
    gh.require_ready(cwd)?;
    gh.release_tags.get_or(&slug.to_ascii_lowercase(), || {
        let endpoint = format!("repos/{owner}/{repo}/releases/latest");
        let out = gh.run_bounded(
            cwd,
            &[
                "api",
                &endpoint,
                "--hostname",
                "github.com",
                "--jq",
                ".tag_name",
            ],
            MAX_RELEASE_TAG_BYTES,
        )?;
        let tag = String::from_utf8_lossy(&out).trim().to_string();
        if tag.is_empty() || tag == "null" || tag.chars().any(char::is_control) {
            return Err(Error::Github(format!(
                "{slug} has no readable release tag."
            )));
        }
        Ok(tag)
    })
}

/// Moves a pull request out of draft, or back into it.
pub(crate) fn set_pull_request_draft(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    draft: bool,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    let n = number.to_string();
    let mut args = vec!["pr", "ready", &n];
    if draft {
        args.push("--undo");
    }
    gh.run_loc(loc, &args)?;
    Ok(())
}

/// "Re-run failed jobs" on each workflow run. One GitHub refuses does not keep the others from
/// starting; the first refusal is returned. Through `gh api`, whose path names the repository
/// for a remote one too; `gh run rerun` would need a `--repo` of its own.
pub(crate) fn rerun_failed_jobs(gh: &Gh, loc: RepoLocation<'_>, run_ids: &[u64]) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    let mut outcome = Ok(());
    for id in run_ids {
        let path = format!("repos/{{owner}}/{{repo}}/actions/runs/{id}/rerun-failed-jobs");
        let started = gh.run_loc(loc, &["api", "--method", "POST", &path]);
        if outcome.is_ok() {
            outcome = started.map(|_| ());
        }
    }
    Ok(outcome?)
}

/// Merges the base branch into the pull request's branch.
pub(crate) fn update_pull_request_branch(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    gh.run_loc(loc, &["pr", "update-branch", &number.to_string()])?;
    Ok(())
}

/// Who can review or be assigned, and the labels the repository has.
pub(crate) fn pull_request_candidates(
    gh: &Gh,
    loc: RepoLocation<'_>,
) -> Result<PullRequestCandidates> {
    gh.require_ready(loc.cwd())?;
    let repo = parse(&gh.run_loc(loc, &["repo", "view", "--json", REPO_PEOPLE_FIELDS])?)?;
    let mut users: Vec<String> = repo["assignableUsers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|u| text(&u["login"]))
        .collect();
    users.sort_by_key(|u| u.to_lowercase());
    Ok(PullRequestCandidates {
        users,
        labels: labels_from(&repo["labels"]),
        repository: text(&repo["nameWithOwner"]),
        viewer: viewer_login(gh, loc.cwd()).unwrap_or_default(),
    })
}

/// Applies the changes to reviewers, assignees and labels in one `gh` call.
pub(crate) fn edit_pull_request(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    edit: &PullRequestEdit,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    let n = number.to_string();
    let joined: Vec<(&str, String)> = [
        ("--add-reviewer", &edit.add_reviewers),
        ("--remove-reviewer", &edit.remove_reviewers),
        ("--add-assignee", &edit.add_assignees),
        ("--remove-assignee", &edit.remove_assignees),
        ("--add-label", &edit.add_labels),
        ("--remove-label", &edit.remove_labels),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(flag, names)| (flag, names.join(",")))
    .collect();
    if joined.is_empty() {
        return Ok(());
    }
    let mut args = vec!["pr", "edit", &n];
    for (flag, value) in &joined {
        args.extend([*flag, value.as_str()]);
    }
    gh.run_loc(loc, &args)?;
    Ok(())
}

/// Documentation links Oxide itself ships (language servers and developer tools). Matched whole.
const FIXED_DOCUMENTATION_URLS: [&str; 6] = [
    "https://github.com/microsoft/pyright/blob/main/docs/installation.md",
    "https://github.com/typescript-language-server/typescript-language-server",
    "https://rust-analyzer.github.io/book/installation.html",
    "https://clangd.llvm.org/installation",
    "https://git-scm.com/downloads",
    "https://cli.github.com/",
];

/// Parses a link for the system browser: `https`, no userinfo, no whitespace or control
/// characters. Returns the host, with `:port` when the link names a port other than 443, so the
/// confirmation shows where the link really goes and a listed host on another port is not
/// mistaken for the listed service.
fn parse_https_link(url: &str) -> Result<String> {
    let unexpected = || Error::Github(format!("Unexpected link: {}", redact_url_credentials(url)));
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(unexpected());
    }
    let parsed = url::Url::parse(url).map_err(|_| unexpected())?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(unexpected());
    }
    let host = parsed
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(unexpected)?;
    Ok(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

fn is_listed_host(host: &str) -> bool {
    host == "github.com"
        || host.ends_with(".github.com")
        || host.ends_with(".githubusercontent.com")
}

/// A link that may open without asking: GitHub, or one of the fixed documentation URLs. Any
/// other well-formed `https` host is [`Error::UnlistedLinkHost`], for the UI to confirm.
pub fn checked_url(url: &str) -> Result<&str> {
    let host = parse_https_link(url)?;
    if is_listed_host(&host) || FIXED_DOCUMENTATION_URLS.contains(&url) {
        Ok(url)
    } else {
        Err(Error::UnlistedLinkHost { host })
    }
}

/// A well-formed `https` link on any host, for after the user confirmed the host.
pub fn confirmed_url(url: &str) -> Result<&str> {
    parse_https_link(url).map(|_| url)
}

/// A well-formed `http` or `https` link clicked in a terminal, with no embedded credentials.
pub fn terminal_url(url: &str) -> Result<&str> {
    let unexpected =
        || Error::Terminal(format!("Unexpected link: {}", redact_url_credentials(url)));
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(unexpected());
    }
    let parsed = url::Url::parse(url).map_err(|_| unexpected())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(unexpected());
    }
    parsed
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(unexpected)?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// docs/contracts.md "The `gh` CLI": the fields Oxide asks `gh` for.
    const CONTRACTS_DOC: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/contracts.md"
    ));

    #[test]
    fn every_json_field_asked_of_gh_is_listed_in_the_contracts_doc() {
        let missing: Vec<String> = [
            PR_FIELDS,
            PR_DETAIL_EXTRA_FIELDS,
            ISSUE_FIELDS,
            ISSUE_DETAIL_FIELDS,
            REPO_SETTINGS_FIELDS,
            REPO_PEOPLE_FIELDS,
            REPO_LIST_FIELDS,
            REPO_DEFAULT_BRANCH_FIELDS,
        ]
        .iter()
        .flat_map(|set| set.split(','))
        .map(|field| format!("`{field}`"))
        .filter(|marker| !CONTRACTS_DOC.contains(marker))
        .collect();
        assert!(
            missing.is_empty(),
            "docs/contracts.md does not list {missing:?}: add one row per field under \"The gh CLI\""
        );
    }

    #[test]
    fn listed_hosts_and_fixed_documentation_open_directly() {
        for url in [
            "https://github.com/fake/repo/actions/runs/1",
            "https://api.github.com/x",
            "https://avatars.githubusercontent.com/u/1",
            "https://rust-analyzer.github.io/book/installation.html",
            "https://clangd.llvm.org/installation",
        ] {
            assert_eq!(checked_url(url).unwrap(), url, "{url}");
        }
    }

    #[test]
    fn every_language_tool_and_developer_tool_guide_opens_directly() {
        let home = tempfile::tempdir().unwrap();
        for tool in crate::language_server::tools(home.path()) {
            checked_url(&tool.documentation).unwrap();
        }
        for tool in crate::desktop_tools::developer_tools() {
            checked_url(&tool.documentation).unwrap();
        }
    }

    #[test]
    fn node_ids_are_base64url_text_never_a_file_reference() {
        for id in ["IC_kwDOAbc123-_", "MDEyOklzc3VlQ29tbWVudDE="] {
            assert_eq!(checked_node_id(id).unwrap(), id);
        }
        for id in [
            "",
            "@/etc/passwd",
            "@x",
            "a b",
            "a\nb",
            "id=1&x",
            "a/b",
            "é",
        ] {
            assert!(checked_node_id(id).is_err(), "{id:?}");
        }
    }

    #[test]
    fn foreign_hosts_ask_for_confirmation_with_the_host() {
        for (url, host) in [
            ("https://evil.example/", "evil.example"),
            ("https://notgithub.com/", "notgithub.com"),
            (
                "https://github.com.evil.example/",
                "github.com.evil.example",
            ),
            ("https://clangd.llvm.org/other", "clangd.llvm.org"),
            ("https://evil.example:8443/x", "evil.example:8443"),
            ("https://github.com:8443/x", "github.com:8443"),
        ] {
            match checked_url(url) {
                Err(Error::UnlistedLinkHost { host: h }) => assert_eq!(h, host),
                other => panic!("{url}: {other:?}"),
            }
            assert_eq!(confirmed_url(url).unwrap(), url);
        }
    }

    #[test]
    fn malformed_or_dangerous_links_are_refused_even_when_confirmed() {
        for url in [
            "https://github.com@evil.example/",
            "https://user:pw@github.com/",
            "http://github.com/",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://github.com/a b",
            "https://github.com/a\tb",
            "https://github.com/a\nb",
            "https://github.com/\u{7}",
            "https://",
            "",
        ] {
            assert!(matches!(checked_url(url), Err(Error::Github(_))), "{url:?}");
            assert!(
                matches!(confirmed_url(url), Err(Error::Github(_))),
                "{url:?}"
            );
        }
    }

    #[test]
    fn a_value_fetched_across_a_clear_or_remove_is_not_kept() {
        let cache: Cached<&str, &str> = Cached::default();
        let fetched = cache.get_or(&"repo", || {
            // The account changes while the old one is still being asked.
            cache.clear();
            Ok::<_, ()>("old account")
        });
        assert_eq!(fetched, Ok("old account"));
        assert_eq!(
            cache.get_or(&"repo", || Ok::<_, ()>("new account")),
            Ok("new account")
        );

        cache.remove(&"repo");
        let fetched = cache.get_or(&"repo", || {
            cache.remove(&"repo");
            Ok::<_, ()>("stale")
        });
        assert_eq!(fetched, Ok("stale"));
        assert_eq!(cache.get_or(&"repo", || Ok::<_, ()>("fresh")), Ok("fresh"));
    }

    /// Runs `ask` on its own thread and gives up after a while, so a hang fails the test.
    fn within_seconds<T: Send + 'static>(ask: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(ask()));
        rx.recv_timeout(Duration::from_secs(10)).ok()
    }

    #[test]
    fn a_check_that_panics_does_not_leave_later_callers_waiting_forever() {
        let bin = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let gh = std::sync::Arc::new(fake_gh(bin.path(), &serde_json::json!({"auth": "ok"})));

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            gh.availability_checked_by(|| panic!("gh auth status unwound"))
        }));
        assert!(panicked.is_err());

        let later = {
            let gh = gh.clone();
            let cwd = cwd.path().to_path_buf();
            within_seconds(move || gh.availability(&cwd).0)
        };
        assert_eq!(later, Some(GithubAvailability::Ready));
    }

    /// A `Gh` that finds only the fake `gh` fixture, with the given state.
    fn fake_gh(dir: &Path, state: &serde_json::Value) -> Gh {
        crate::fake_gh::install(dir, state);
        let gh = Gh::default();
        gh.set_search_path(Some(vec![dir.to_path_buf()]));
        gh
    }

    #[test]
    fn a_failed_auth_check_forgets_the_viewer_and_repository_metadata() {
        let bin = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            bin.path(),
            &serde_json::json!({"auth": "ok", "viewer": "me"}),
        );
        assert_eq!(gh.availability(cwd.path()).0, GithubAvailability::Ready);
        assert_eq!(viewer_login(&gh, cwd.path()).as_deref(), Some("me"));

        // The ready answer expires, `gh` is logged out, then logged in as someone else.
        gh.auth_check.slot.lock_recover().ready_at = None;
        std::fs::write(bin.path().join("state.json"), r#"{"auth": "logged_out"}"#).unwrap();
        assert_eq!(gh.availability(cwd.path()).0, GithubAvailability::LoggedOut);
        std::fs::write(
            bin.path().join("state.json"),
            r#"{"auth": "ok", "viewer": "someone"}"#,
        )
        .unwrap();

        assert_eq!(viewer_login(&gh, cwd.path()).as_deref(), Some("someone"));
    }

    #[test]
    fn resolves_bot_and_user_avatar_urls_distinctly() {
        let bin = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            bin.path(),
            &serde_json::json!({
                "auth": "ok",
                "user_avatars": {
                    "dependabot[bot]": "https://avatars.githubusercontent.com/in/29110?v=4"
                }
            }),
        );

        assert_eq!(
            resolve_avatar_url(&gh, cwd.path(), "app/dependabot", 20).unwrap(),
            "https://avatars.githubusercontent.com/in/29110?v=4&size=40"
        );
        assert_eq!(
            resolve_avatar_url(&gh, cwd.path(), "dependabot[bot]", 20).unwrap(),
            "https://avatars.githubusercontent.com/in/29110?v=4&size=40"
        );
        assert_eq!(
            resolve_avatar_url(&gh, cwd.path(), "dependabot", 20).unwrap(),
            "https://avatars.githubusercontent.com/dependabot?size=40"
        );
        assert!(resolve_avatar_url(&gh, cwd.path(), "../evil", 20).is_err());
    }

    #[test]
    fn latest_release_tag_reads_the_named_repository_and_refuses_bad_slugs() {
        let bin = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            bin.path(),
            &serde_json::json!({
                "auth": "ok",
                "latest_releases": {"fake/repo": "v1.0.7"}
            }),
        );

        assert_eq!(
            latest_release_tag(&gh, cwd.path(), "fake/repo").unwrap(),
            "v1.0.7"
        );
        assert!(latest_release_tag(&gh, cwd.path(), "fake/unreleased").is_err());
        assert!(latest_release_tag(&gh, cwd.path(), "../evil").is_err());
        assert!(latest_release_tag(&gh, cwd.path(), "-fake/repo").is_err());
        let long = format!("fake/{}", "r".repeat(101));
        assert!(latest_release_tag(&gh, cwd.path(), &long).is_err());
    }

    #[test]
    fn pull_request_draft_default_head_ignores_untracked_files() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            crate::git_command::GitCommand::user_initiated(repo.path())
                .args(args.iter().copied())
                .run()
                .unwrap()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(repo.path().join("README.md"), "init\n").unwrap();
        git(&["add", "README.md"]);
        git(&["commit", "-m", "init"]);
        git(&["checkout", "-b", "feature/fast-draft"]);
        std::fs::write(repo.path().join("work.txt"), "change\n").unwrap();
        git(&["add", "work.txt"]);
        git(&["commit", "-m", "work"]);

        // Populate 500 x 64 KiB untracked files so full `git status` would be slow.
        let payload = vec![b'a'; 64 * 1024];
        for idx in 0..500 {
            std::fs::write(
                repo.path().join(format!("untracked_{idx:03}.txt")),
                &payload,
            )
            .unwrap();
        }

        let start = Instant::now();
        let head = default_head(repo.path(), &["feature/fast-draft".into()]).unwrap();
        let elapsed = start.elapsed();
        eprintln!(
            "PERF-06 default_head with 500x64KiB untracked files: {:.2} ms",
            elapsed.as_secs_f64() * 1000.0
        );
        assert_eq!(head, "feature/fast-draft");
        #[cfg(not(debug_assertions))]
        assert!(
            elapsed < Duration::from_millis(100),
            "default_head took {elapsed:?}, expected < 100ms"
        );

        // Detached HEAD falls back to `heads.first()` or returns the detached-HEAD error.
        let sha = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "--detach", sha.trim()]);
        assert_eq!(git::current_branch(repo.path()).unwrap(), None);
        assert_eq!(
            default_head(repo.path(), &["feature/fast-draft".into()]).unwrap(),
            "feature/fast-draft"
        );
        assert!(default_head(repo.path(), &[]).is_err());
    }
}

/// Adds a conversation comment.
pub(crate) fn comment_pull_request(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    body: &str,
) -> Result<()> {
    let body = body.trim();
    if body.is_empty() {
        return Err(Error::Github("Write a comment first.".into()));
    }
    gh.require_ready(loc.cwd())?;
    gh.run_loc(loc, &["pr", "comment", &number.to_string(), "--body", body])?;
    Ok(())
}

/// A GraphQL node id (`IC_kwDO...`, `PRR_...`, `I_...`) is base64url-style text. Anything else,
/// notably a leading `@`, which `gh api -F` would read as a file, is refused.
fn checked_node_id(id: &str) -> Result<&str> {
    if !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'='))
    {
        Ok(id)
    } else {
        Err(Error::Github("That GitHub id is not valid.".into()))
    }
}

/// Rewrites a conversation comment of a pull request or an issue (both are issue comments to GitHub).
pub fn edit_comment(gh: &Gh, cwd: &Path, id: &str, body: &str) -> Result<()> {
    let id = checked_node_id(id)?;
    let body = body.trim();
    if body.is_empty() {
        return Err(Error::Github(
            "A comment cannot be empty; delete it instead.".into(),
        ));
    }
    gh.require_ready(cwd)?;
    gh.run(
        cwd,
        &[
            "api",
            "graphql",
            "-f",
            &format!("id={id}"),
            "-f",
            &format!("body={body}"),
            "-f",
            "query=mutation($id:ID!,$body:String!){updateIssueComment(input:{id:$id,body:$body}){issueComment{id}}}",
        ],
    )?;
    Ok(())
}

/// Deletes a conversation comment of a pull request or an issue.
pub fn delete_comment(gh: &Gh, cwd: &Path, id: &str) -> Result<()> {
    let id = checked_node_id(id)?;
    gh.require_ready(cwd)?;
    gh.run(
        cwd,
        &[
            "api",
            "graphql",
            "-f",
            &format!("id={id}"),
            "-f",
            "query=mutation($id:ID!){deleteIssueComment(input:{id:$id}){clientMutationId}}",
        ],
    )?;
    Ok(())
}

/// The merge methods the repository allows, whether it deletes merged
/// branches on its own, and whether the viewer has write/maintain/admin permission.
fn merge_settings(gh: &Gh, loc: RepoLocation<'_>) -> Result<RepoMergeSettings> {
    gh.merge_settings
        .get_or(&loc.cache_key(), || read_merge_settings(gh, loc))
}

fn read_merge_settings(gh: &Gh, loc: RepoLocation<'_>) -> Result<RepoMergeSettings> {
    let repo = parse(&gh.run_loc(loc, &["repo", "view", "--json", REPO_SETTINGS_FIELDS])?)?;
    let allowed = |key: &str| repo[key].as_bool().unwrap_or(false);
    let methods = [
        ("mergeCommitAllowed", MergeMethod::Merge),
        ("squashMergeAllowed", MergeMethod::Squash),
        ("rebaseMergeAllowed", MergeMethod::Rebase),
    ]
    .into_iter()
    .filter(|(key, _)| allowed(key))
    .map(|(_, method)| method)
    .collect();
    let viewer_can_merge = match repo.get("viewerPermission").and_then(|v| v.as_str()) {
        Some(perm) => matches!(perm, "ADMIN" | "MAINTAIN" | "WRITE"),
        None => repo.get("viewerPermission").is_none(),
    };
    Ok(RepoMergeSettings {
        methods,
        delete_branch_on_merge: allowed("deleteBranchOnMerge"),
        viewer_can_merge,
        viewer_is_admin: repo["viewerPermission"].as_str() == Some("ADMIN"),
    })
}

/// Merges with a method the repository allows, or with `auto` turns on
/// auto-merge: GitHub merges once the required checks pass, and deletes the
/// branch itself if the repository is set to. The caller holds the checkout's
/// Git lock: deleting the branch may move the checkout off it.
pub(crate) fn merge_pull_request(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    method: MergeMethod,
    delete_branch: bool,
    auto: bool,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    // Cached settings may predate a change on GitHub: read them again once before refusing.
    // Settings just read are current, so they are not read twice.
    let key = loc.cache_key();
    let (settings, cached) = gh
        .merge_settings
        .get_or_report(&key, || read_merge_settings(gh, loc))?;
    let mut ok = settings.methods.contains(&method);
    if !ok && cached {
        gh.merge_settings.remove(&key);
        ok = merge_settings(gh, loc)?.methods.contains(&method);
    }
    if !ok {
        return Err(Error::Github(format!(
            "The repository does not allow {} merges.",
            method.name()
        )));
    }
    let n = number.to_string();
    let mut args = vec!["pr", "merge", &n, method.flag()];
    if auto {
        args.push("--auto");
    } else if delete_branch {
        args.push("--delete-branch");
    }
    gh.run_loc(loc, &args)?;
    // GitHub now preselects the method just used: read it again for the next pull request.
    gh.default_merge_methods.remove(&key);
    Ok(())
}

/// Disables auto-merge on a pull request.
pub(crate) fn disable_auto_merge(gh: &Gh, loc: RepoLocation<'_>, number: u32) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    gh.run_loc(loc, &["pr", "merge", &number.to_string(), "--disable-auto"])?;
    Ok(())
}

/// Closes a pull request without merging it, leaving the base branch alone.
pub(crate) fn close_pull_request(gh: &Gh, loc: RepoLocation<'_>, number: u32) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    gh.run_loc(loc, &["pr", "close", &number.to_string()])?;
    Ok(())
}

const ISSUE_FIELDS: &str =
    "number,title,state,stateReason,author,url,createdAt,comments,labels,assignees";
const ISSUE_DETAIL_FIELDS: &str =
    "number,title,body,state,stateReason,author,url,createdAt,comments,labels,assignees";

/// An issue linked as a parent, sub-issue, or dependency (`blockedBy` / `blocking`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedIssue {
    pub number: u32,
    pub title: String,
    /// `OPEN` or `CLOSED`.
    pub state: String,
    /// `COMPLETED`, `NOT_PLANNED`, or `REOPENED`; empty while open.
    pub state_reason: String,
    pub url: String,
    /// `owner/name` of the repository the linked issue is in.
    pub repository: String,
    /// Whether this linked issue lives in a different repository than the current one.
    pub cross_repository: bool,
    /// GitHub logins assigned to this linked issue.
    #[serde(default)]
    pub assignees: Vec<String>,
    /// Count of open blockers on this linked issue.
    #[serde(default)]
    pub blocked_by_count: u32,
}

/// One of the statuses GitHub gives an issue, such as "In review" or "Not planned".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueStatus {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueSummary {
    pub number: u32,
    pub title: String,
    /// `OPEN` or `CLOSED`.
    pub state: String,
    /// Why a closed issue was closed: `COMPLETED` or `NOT_PLANNED`; empty while open.
    pub state_reason: String,
    pub author: String,
    pub url: String,
    pub comments_count: u32,
    pub created_at: String,
    pub labels: Vec<PullRequestLabel>,
    pub assignees: Vec<String>,
    pub parent: Option<LinkedIssue>,
    pub sub_issues_total: u32,
    pub sub_issues_completed: u32,
    pub blocked_by_count: u32,
    /// `None` when GitHub does not offer issue statuses for the repository.
    pub status: Option<IssueStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    pub number: u32,
    pub title: String,
    pub body: String,
    pub state: String,
    pub state_reason: String,
    pub author: String,
    pub url: String,
    pub created_at: String,
    pub labels: Vec<PullRequestLabel>,
    pub assignees: Vec<String>,
    /// The signed-in GitHub user.
    pub viewer: String,
    /// GitHub's GraphQL node id of the issue; empty when the timeline could not be read.
    pub node_id: String,
    /// Comments and activity, oldest first. Only the comments when GitHub refused the
    /// timeline query.
    pub timeline: Vec<TimelineItem>,
    /// Whether GitHub has more activity than Oxide read; every comment is still in `timeline`,
    /// but those only `gh` gave carry no reactions (`None`) and no signed images, so their
    /// private attachments stay unresolved.
    pub timeline_truncated: bool,
    /// The reactions on the description; none when GitHub refused the timeline query.
    pub reactions: Vec<ReactionGroup>,
    /// Signed URLs for the private user attachments shown in the description and comments;
    /// empty when the timeline could not be read.
    pub signed_images: Vec<SignedImage>,
    /// Parent issue when this issue is a sub-issue.
    pub parent: Option<LinkedIssue>,
    /// Total number of sub-issues reported by `subIssuesSummary`.
    pub sub_issues_total: u32,
    /// Completed sub-issues reported by `subIssuesSummary`.
    pub sub_issues_completed: u32,
    /// First page of sub-issues (up to 50).
    pub sub_issues: Vec<LinkedIssue>,
    /// Count of open blockers from `issueDependenciesSummary.blockedBy`.
    pub blocked_by_count: u32,
    /// Issues blocking this issue (up to 50).
    pub blocked_by: Vec<LinkedIssue>,
    /// Issues blocked by this issue (up to 50).
    pub blocking: Vec<LinkedIssue>,
    /// `None` when GitHub does not offer issue statuses for the repository.
    pub status: Option<IssueStatus>,
    /// The statuses the signed-in user can set; empty when they cannot.
    pub statuses: Vec<IssueStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuesState {
    pub availability: GithubAvailability,
    pub guidance: Option<String>,
}

/// Why an issue is closed, as the web's close menu offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IssueCloseReason {
    Completed,
    NotPlanned,
}

/// One file of the repository's `.github/ISSUE_TEMPLATE` directory, `config.yml` included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueTemplateFile {
    pub name: String,
    pub content: String,
}

/// Changes to an issue's text, assignees and labels; `None` leaves the text alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueEdit {
    pub title: Option<String>,
    pub body: Option<String>,
    pub add_assignees: Vec<String>,
    pub remove_assignees: Vec<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
}

fn issue_summary_from(v: &serde_json::Value) -> IssueSummary {
    IssueSummary {
        number: v["number"].as_u64().unwrap_or(0) as u32,
        title: text(&v["title"]),
        state: text(&v["state"]),
        state_reason: text(&v["stateReason"]),
        author: text(&v["author"]["login"]),
        url: text(&v["url"]),
        comments_count: v["comments"].as_array().map(|c| c.len()).unwrap_or(0) as u32,
        created_at: text(&v["createdAt"]),
        labels: labels_from(&v["labels"]),
        assignees: logins_from(&v["assignees"]),
        parent: None,
        sub_issues_total: 0,
        sub_issues_completed: 0,
        blocked_by_count: 0,
        status: None,
    }
}

fn logins_from(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| text(&a["login"]))
        .collect()
}

/// The user's repositories whose name or description contains `query`.
pub fn search_repositories(gh: &Gh, cwd: &Path, query: &str) -> Result<Vec<GithubRepository>> {
    gh.require_ready(cwd)?;
    let list = parse(&gh.run(
        cwd,
        &["repo", "list", "--limit", "200", "--json", REPO_LIST_FIELDS],
    )?)?;
    let query = query.trim().to_lowercase();
    Ok(list
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|r| GithubRepository {
            name_with_owner: r["nameWithOwner"].as_str().unwrap_or_default().into(),
            description: r["description"].as_str().unwrap_or_default().into(),
            is_private: r["isPrivate"].as_bool().unwrap_or(false),
        })
        .filter(|r| {
            r.name_with_owner.to_lowercase().contains(&query)
                || r.description.to_lowercase().contains(&query)
        })
        .collect())
}

/// Clones `name_with_owner` into `dest`, which does not exist yet.
pub fn clone_repository(gh: &Gh, name_with_owner: &str, dest: &Path) -> Result<()> {
    let parent = dest.parent().unwrap_or(dest);
    gh.require_ready(parent)?;
    gh.run(
        parent,
        &["repo", "clone", name_with_owner, &dest.to_string_lossy()],
    )?;
    Ok(())
}

pub fn issues_state(gh: &Gh, cwd: &Path) -> IssuesState {
    let (availability, guidance) = gh.availability(cwd);
    IssuesState {
        availability,
        guidance,
    }
}

/// Issues of the repository, open or closed, optionally only those the user opened and
/// narrowed by a search (see [`search_rows`]).
pub(crate) fn list_issues(
    gh: &Gh,
    loc: RepoLocation<'_>,
    closed: bool,
    mine: bool,
    search: &str,
) -> Result<Vec<IssueSummary>> {
    gh.require_ready(loc.cwd())?;
    let mut args = vec![
        "issue",
        "list",
        "--limit",
        MAX_LISTED,
        "--json",
        ISSUE_FIELDS,
        "--state",
        if closed { "closed" } else { "open" },
    ];
    if mine {
        args.extend(["--author", "@me"]);
    }
    let list = search_rows(search, |query| {
        let mut args = args.clone();
        if let Some(query) = query {
            args.extend(["--search", query]);
        }
        parse(&gh.run_loc(loc, &args)?)
    })?;
    let mut summaries: Vec<IssueSummary> = list.iter().map(issue_summary_from).collect();
    enrich_issue_list_relationships(gh, loc, &mut summaries);
    Ok(summaries)
}

/// Best-effort GraphQL enrichment of `parent`, `subIssuesSummary`, open `blockedBy` count and
/// status for the listed issues in a single round trip; leaves fields empty/zero if unavailable.
/// A host without issue statuses refuses the whole query, which is then asked without them.
fn enrich_issue_list_relationships(gh: &Gh, loc: RepoLocation<'_>, summaries: &mut [IssueSummary]) {
    if summaries.is_empty() {
        return;
    }
    let query = |status: &str| -> Result<serde_json::Value> {
        let fields = summaries
            .iter()
            .enumerate()
            .map(|(i, s)| {
                format!(
                    "i{i}:issue(number:{}){{{} {status}}}",
                    s.number,
                    timeline::ISSUE_LIST_RELATIONSHIP_FIELDS
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let query = format!(
            "query=query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
        );
        let out = gh.run_loc(
            loc,
            &[
                "api",
                "graphql",
                "-F",
                "owner={owner}",
                "-F",
                "name={repo}",
                "-f",
                &query,
                "--jq",
                ".data.repository",
            ],
        )?;
        parse(&out)
    };
    // Only a host that has no statuses is asked again; other failures are not retried.
    let listed = query("status{id name}").or_else(|err| {
        if err.to_string().contains("doesn't exist on type") {
            query("")
        } else {
            Err(err)
        }
    });
    let repo = match listed {
        Ok(repo) => repo,
        Err(err) => {
            oxide_platform::diag::best_effort("enrich_issue_list_relationships", Err::<(), _>(err));
            return;
        }
    };
    for (i, summary) in summaries.iter_mut().enumerate() {
        let node = &repo[format!("i{i}")];
        if node.is_null() {
            continue;
        }
        let current_repo = timeline::repo_name_from_url(&summary.url);
        summary.parent = timeline::linked_issue_from(&node["parent"], &current_repo);
        let (sub_issues_total, sub_issues_completed, blocked_by_count) =
            timeline::relationship_counts(node);
        summary.sub_issues_total = sub_issues_total;
        summary.sub_issues_completed = sub_issues_completed;
        summary.blocked_by_count = blocked_by_count;
        summary.status = issue_status_from(&node["status"]);
    }
}

fn issue_status_from(v: &serde_json::Value) -> Option<IssueStatus> {
    let status = IssueStatus {
        id: text(&v["id"]),
        name: text(&v["name"]),
    };
    (!status.id.is_empty()).then_some(status)
}

/// The status of an issue and, when the signed-in user can change it, the ones to choose from.
/// Best effort: a host without issue statuses gives neither.
fn issue_statuses(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
) -> (Option<IssueStatus>, Vec<IssueStatus>) {
    const QUERY: &str = "query=query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){planningStatuses(first:50){nodes{id name}} issue(number:$number){viewerCanSetStatus status{id name}}}}";
    let number = format!("number={number}");
    let result = gh
        .run_loc(
            loc,
            &[
                "api",
                "graphql",
                "-F",
                "owner={owner}",
                "-F",
                "name={repo}",
                "-F",
                &number,
                "-f",
                QUERY,
                "--jq",
                ".data.repository",
            ],
        )
        .map_err(Error::from)
        .and_then(|out| parse(&out));
    let repo = match result {
        Ok(repo) => repo,
        Err(err) => {
            oxide_platform::diag::best_effort("issue_statuses", Err::<(), _>(err));
            return (None, Vec::new());
        }
    };
    let issue = &repo["issue"];
    let statuses = if issue["viewerCanSetStatus"].as_bool() == Some(true) {
        repo["planningStatuses"]["nodes"]
            .as_array()
            .map(|nodes| nodes.iter().filter_map(issue_status_from).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    (issue_status_from(&issue["status"]), statuses)
}

/// Sets the status of an issue; a closing status closes it. `duplicate_of` names the issue a
/// duplicate repeats.
pub(crate) fn set_issue_status(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    status_id: &str,
    duplicate_of: Option<u32>,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    let ids = format!(
        "query=query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{issue(number:{number}){{id}}{}}}}}",
        duplicate_of
            .map(|other| format!(" duplicate:issue(number:{other}){{id}}"))
            .unwrap_or_default()
    );
    let repo = parse(&gh.run_loc(
        loc,
        &[
            "api",
            "graphql",
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-f",
            &ids,
            "--jq",
            ".data.repository",
        ],
    )?)?;
    let issue = format!("issue={}", text(&repo["issue"]["id"]));
    let status = format!("status={status_id}");
    let duplicate = duplicate_of.map(|_| format!("duplicate={}", text(&repo["duplicate"]["id"])));
    let mutation = match duplicate {
        Some(_) => {
            "query=mutation($issue:ID!,$status:ID!,$duplicate:ID!){setIssueStatus(input:{issueId:$issue,statusId:$status,duplicateIssueId:$duplicate}){clientMutationId}}"
        }
        None => {
            "query=mutation($issue:ID!,$status:ID!){setIssueStatus(input:{issueId:$issue,statusId:$status}){clientMutationId}}"
        }
    };
    let mut args = vec!["api", "graphql", "-f", &issue, "-f", &status];
    if let Some(duplicate) = &duplicate {
        args.extend(["-f", duplicate]);
    }
    args.extend(["-f", mutation]);
    gh.run_loc(loc, &args)?;
    Ok(())
}

/// The issue templates the repository offers on GitHub, as the files they are written in.
/// [`parse_issue_templates`] reads them: the YAML forms and Markdown templates are the web's format.
pub(crate) fn issue_templates(gh: &Gh, loc: RepoLocation<'_>) -> Result<Vec<IssueTemplateFile>> {
    gh.require_ready(loc.cwd())?;
    const DIR: &str = "repos/{owner}/{repo}/contents/.github/ISSUE_TEMPLATE";
    let listing = match gh.run_loc(
        loc,
        &[
            "api",
            DIR,
            "--jq",
            r#".[] | select(.type == "file") | .name"#,
        ],
    ) {
        Ok(listing) => listing,
        // No such directory: the repository has no templates, which is not a failure.
        Err(GhError::Failed(message))
            if message.contains("Not Found") || message.contains("404") =>
        {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e.into()),
    };
    let names: Vec<&str> = listing
        .lines()
        .map(str::trim)
        .filter(|name| {
            let name = name.to_ascii_lowercase();
            [".yml", ".yaml", ".md"]
                .iter()
                .any(|ext| name.ends_with(ext))
        })
        .collect();
    let fetched: Vec<Result<IssueTemplateFile>> = std::thread::scope(|scope| {
        let handles: Vec<_> = names
            .iter()
            .map(|name| {
                scope.spawn(move || {
                    let path = format!("{DIR}/{name}");
                    let content = gh.run_loc(
                        loc,
                        &[
                            "api",
                            &path,
                            "-H",
                            "Accept: application/vnd.github.raw+json",
                        ],
                    )?;
                    Ok(IssueTemplateFile {
                        name: (*name).to_string(),
                        content,
                    })
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    let mut files = fetched.into_iter().collect::<Result<Vec<_>>>()?;
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

/// One issue with its description and Activity Timeline; a `poll` reads only the first page
/// of the timeline (see [`timeline::timeline`]).
pub(crate) fn issue_detail(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    poll: bool,
) -> Result<IssueDetail> {
    gh.require_ready(loc.cwd())?;
    let n = number.to_string();
    let (view, viewer, timeline, statuses) = std::thread::scope(|scope| {
        let viewer = scope.spawn(|| viewer_login(gh, loc.cwd()));
        let statuses = scope.spawn(|| issue_statuses(gh, loc, number));
        let timeline = scope.spawn(|| timeline::timeline(gh, loc, Subject::Issue, number, poll));
        let view = gh.run_loc(loc, &["issue", "view", &n, "--json", ISSUE_DETAIL_FIELDS]);
        (view, join(viewer), join(timeline), join(statuses))
    });
    let v = parse(&view?)?;
    let (status, statuses) = statuses;
    let Timeline {
        node_id,
        reactions,
        mut items,
        signed_images,
        truncated,
        parent,
        sub_issues_total,
        sub_issues_completed,
        sub_issues,
        blocked_by_count,
        blocked_by,
        blocking,
    } = timeline.unwrap_or_default();
    timeline::merge_conversation(&mut items, fallback_timeline(&v));
    Ok(IssueDetail {
        number: v["number"].as_u64().unwrap_or(0) as u32,
        title: text(&v["title"]),
        body: text(&v["body"]),
        state: text(&v["state"]),
        state_reason: text(&v["stateReason"]),
        author: text(&v["author"]["login"]),
        url: text(&v["url"]),
        created_at: text(&v["createdAt"]),
        labels: labels_from(&v["labels"]),
        assignees: logins_from(&v["assignees"]),
        viewer: viewer.unwrap_or_default(),
        node_id,
        timeline: items,
        timeline_truncated: truncated,
        reactions,
        signed_images,
        parent,
        sub_issues_total,
        sub_issues_completed,
        sub_issues,
        blocked_by_count,
        blocked_by,
        blocking,
        status,
        statuses,
    })
}

pub(crate) fn create_issue(
    gh: &Gh,
    loc: RepoLocation<'_>,
    title: &str,
    body: &str,
    assignees: &[String],
    labels: &[String],
) -> Result<IssueSummary> {
    gh.require_ready(loc.cwd())?;
    let title = title.trim();
    if title.is_empty() {
        return Err(Error::Github("Write an issue title.".into()));
    }
    let joined_assignees = assignees.join(",");
    let joined_labels = labels.join(",");
    let mut args = vec!["issue", "create", "--title", title, "--body", body];
    if !assignees.is_empty() {
        args.extend(["--assignee", &joined_assignees]);
    }
    if !labels.is_empty() {
        args.extend(["--label", &joined_labels]);
    }
    let output = gh.run_loc(loc, &args)?;
    let url = output.trim();
    let number = url
        .rsplit('/')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| Error::Github("The issue was created but could not be read.".into()))?;
    let Ok(detail) = issue_detail(gh, loc, number, false) else {
        // It exists: an error would make the user create it again.
        return Ok(IssueSummary {
            number,
            title: title.to_string(),
            state: "OPEN".to_string(),
            state_reason: String::new(),
            author: viewer_login(gh, loc.cwd()).unwrap_or_default(),
            url: url.to_string(),
            comments_count: 0,
            created_at: String::new(),
            labels: labels
                .iter()
                .map(|name| PullRequestLabel {
                    name: name.clone(),
                    color: String::new(),
                })
                .collect(),
            assignees: assignees.to_vec(),
            parent: None,
            sub_issues_total: 0,
            sub_issues_completed: 0,
            blocked_by_count: 0,
            status: None,
        });
    };
    Ok(IssueSummary {
        number: detail.number,
        title: detail.title,
        state: detail.state,
        state_reason: detail.state_reason,
        author: detail.author,
        url: detail.url,
        comments_count: 0,
        created_at: detail.created_at,
        labels: detail.labels,
        assignees: detail.assignees,
        parent: detail.parent,
        sub_issues_total: detail.sub_issues_total,
        sub_issues_completed: detail.sub_issues_completed,
        blocked_by_count: detail.blocked_by_count,
        status: detail.status,
    })
}

pub(crate) fn comment_issue(gh: &Gh, loc: RepoLocation<'_>, number: u32, body: &str) -> Result<()> {
    let body = body.trim();
    if body.is_empty() {
        return Err(Error::Github("Write a comment first.".into()));
    }
    gh.require_ready(loc.cwd())?;
    gh.run_loc(
        loc,
        &["issue", "comment", &number.to_string(), "--body", body],
    )?;
    Ok(())
}

/// Closes an issue with a reason, and a comment when there is one to leave.
pub(crate) fn close_issue(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    reason: IssueCloseReason,
    comment: &str,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    let n = number.to_string();
    let comment = comment.trim();
    let mut args = vec![
        "issue",
        "close",
        &n,
        "--reason",
        match reason {
            IssueCloseReason::Completed => "completed",
            IssueCloseReason::NotPlanned => "not planned",
        },
    ];
    if !comment.is_empty() {
        args.extend(["--comment", comment]);
    }
    gh.run_loc(loc, &args)?;
    Ok(())
}

pub(crate) fn reopen_issue(gh: &Gh, loc: RepoLocation<'_>, number: u32) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    gh.run_loc(loc, &["issue", "reopen", &number.to_string()])?;
    Ok(())
}

/// Applies the changes to title, description, assignees and labels in one `gh` call.
pub(crate) fn edit_issue(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    edit: &IssueEdit,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    let n = number.to_string();
    let title = edit.title.as_deref().map(str::trim);
    if title == Some("") {
        return Err(Error::Github("Write an issue title.".into()));
    }
    let mut flags: Vec<(&str, String)> = Vec::new();
    if let Some(title) = title {
        flags.push(("--title", title.to_string()));
    }
    if let Some(body) = &edit.body {
        flags.push(("--body", body.clone()));
    }
    for (flag, names) in [
        ("--add-assignee", &edit.add_assignees),
        ("--remove-assignee", &edit.remove_assignees),
        ("--add-label", &edit.add_labels),
        ("--remove-label", &edit.remove_labels),
    ] {
        if !names.is_empty() {
            flags.push((flag, names.join(",")));
        }
    }
    if flags.is_empty() {
        return Ok(());
    }
    let mut args = vec!["issue", "edit", &n];
    for (flag, value) in &flags {
        args.extend([*flag, value.as_str()]);
    }
    gh.run_loc(loc, &args)?;
    Ok(())
}

/// Updates a pull request's description body via `gh pr edit`.
pub fn edit_pull_request_body(
    gh: &Gh,
    loc: RepoLocation<'_>,
    number: u32,
    body: &str,
) -> Result<()> {
    gh.require_ready(loc.cwd())?;
    let n = number.to_string();
    gh.run_loc(loc, &["pr", "edit", &n, "--body", body])?;
    Ok(())
}

/// Extracts `(username, host)` from `gh auth status` output.
pub fn parse_auth_status_output(output: &str) -> (Option<String>, Option<String>) {
    for line in output.lines() {
        let Some(at) = line.find("Logged in to ") else {
            continue;
        };
        let rest = &line[at + "Logged in to ".len()..];
        let parts: Vec<&str> = rest.split_whitespace().collect();
        let host = parts
            .first()
            .map(|h| (*h).to_string())
            .filter(|h| !h.is_empty());
        let username = parts
            .iter()
            .position(|word| *word == "account" || *word == "as")
            .and_then(|index| parts.get(index + 1))
            .map(|user| user.trim_matches(|c: char| c == '(' || c == ')' || c == ','))
            .filter(|user| !user.is_empty())
            .map(str::to_string);
        if host.is_some() || username.is_some() {
            return (username, host);
        }
    }
    (None, None)
}

/// Checks whether `gh` is signed in and returns the active username and host when available.
pub fn account_status(gh: &Gh, cwd: &Path) -> GithubAccountStatus {
    let Ok(mut command) = gh.command(cwd, ["auth", "status"].iter()) else {
        return GithubAccountStatus {
            authenticated: false,
            username: None,
            host: None,
        };
    };
    let Ok(output) = command.output() else {
        return GithubAccountStatus {
            authenticated: false,
            username: None,
            host: None,
        };
    };
    if !output.status.success() {
        return GithubAccountStatus {
            authenticated: false,
            username: None,
            host: None,
        };
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let (username, host) = parse_auth_status_output(&combined);
    GithubAccountStatus {
        authenticated: true,
        username,
        host,
    }
}

#[cfg(test)]
mod auth_status_tests {
    use super::*;

    #[test]
    fn parses_modern_and_legacy_gh_auth_status_lines() {
        let modern = "github.com\n  ✓ Logged in to github.com account itsmrma (keyring)\n  - Active account: true";
        assert_eq!(
            parse_auth_status_output(modern),
            (Some("itsmrma".into()), Some("github.com".into()))
        );

        let legacy = "github.com\n  ✓ Logged in to github.example.com as octocat (/Users/a/.config/gh/hosts.yml)";
        assert_eq!(
            parse_auth_status_output(legacy),
            (Some("octocat".into()), Some("github.example.com".into()))
        );

        assert_eq!(parse_auth_status_output("not logged in"), (None, None));
    }

    #[test]
    fn check_from_uses_conclusion_even_when_status_lags_as_in_progress() {
        let finished_with_lagging_status = serde_json::json!({
            "__typename": "CheckRun",
            "name": "changes",
            "status": "IN_PROGRESS",
            "conclusion": "SUCCESS",
            "detailsUrl": "https://github.com/getoxide/oxide/actions/runs/1/job/2"
        });
        assert_eq!(
            check_from(&finished_with_lagging_status).state,
            CheckState::Success
        );

        let actually_running = serde_json::json!({
            "__typename": "CheckRun",
            "name": "rust (macos)",
            "status": "IN_PROGRESS",
            "conclusion": null,
        });
        assert_eq!(check_from(&actually_running).state, CheckState::Pending);
    }

    #[test]
    fn check_from_marks_checks_waiting_for_a_runner_as_queued() {
        let queued = serde_json::json!({
            "__typename": "CheckRun",
            "name": "rust (ubuntu)",
            "status": "QUEUED",
            "conclusion": null,
        });
        let parsed = check_from(&queued);
        assert_eq!(parsed.state, CheckState::Pending);
        assert!(parsed.queued);

        let waiting = serde_json::json!({
            "__typename": "CheckRun",
            "name": "rust (windows)",
            "status": "WAITING",
            "conclusion": null,
        });
        let parsed = check_from(&waiting);
        assert_eq!(parsed.state, CheckState::Pending);
        assert!(parsed.queued);
    }

    #[test]
    fn check_from_does_not_mark_running_or_finished_checks_as_queued() {
        let running = serde_json::json!({
            "__typename": "CheckRun",
            "name": "rust (macos)",
            "status": "IN_PROGRESS",
            "conclusion": null,
        });
        let parsed = check_from(&running);
        assert_eq!(parsed.state, CheckState::Pending);
        assert!(!parsed.queued);

        let finished = serde_json::json!({
            "__typename": "CheckRun",
            "name": "changes",
            "status": "COMPLETED",
            "conclusion": "SUCCESS",
        });
        let parsed = check_from(&finished);
        assert_eq!(parsed.state, CheckState::Success);
        assert!(!parsed.queued);
    }

    #[test]
    fn summarize_gh_stderr_strips_cli_usage_dump() {
        let dump = "unknown flag: --repo\n\nDisplay the description and the README of a GitHub repository.\n\nUSAGE\n  gh repo view [<repository>] [flags]\n\nFLAGS\n  -w, --web   Open a repository in the browser\n";
        assert_eq!(summarize_gh_stderr(dump), "unknown flag: --repo");

        let api_err = "gh: Not Found (HTTP 404)";
        assert_eq!(summarize_gh_stderr(api_err), api_err);

        let multiline = "error line 1\n\nmore details without usage section";
        assert_eq!(summarize_gh_stderr(multiline), multiline);
    }
}
