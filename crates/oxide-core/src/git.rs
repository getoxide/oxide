//! Git for a Project's main checkout, through the `git` CLI: argument arrays,
//! never a shell. Reads run concurrently; mutating commands are serialized
//! per checkout.

use crate::git_command::GitCommand;
use crate::{BranchChoice, Core, Error, Result, TerminalBranch, branch};
use oxide_platform::sync::LockExt as _;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Minimum time between two background fetches of one checkout.
pub const FETCH_INTERVAL: Duration = Duration::from_secs(20);

/// Untracked files larger than this are not line-counted for the dirty chip.
pub(crate) const MAX_COUNTED_BYTES: u64 = 8 * 1024 * 1024;

/// Branches that Oxide never pushes to without being told to.
const PROTECTED_BRANCHES: [&str; 2] = ["main", "master"];

/// Minimum time between two checks of one checkout's remote for a Terminal's branch.
pub const REMOTE_CHECK_INTERVAL: Duration = Duration::from_secs(120);

/// Per-checkout locks for mutating Git commands, and the throttles for
/// background fetches and remote checks.
#[derive(Default)]
pub struct GitState {
    locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    last_fetch: Mutex<HashMap<PathBuf, Instant>>,
    last_remote_check: Mutex<HashMap<PathBuf, Instant>>,
}

impl GitState {
    pub fn mutate<T>(&self, cwd: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
        // One checkout reached by two spellings (a link, `C:/` against `C:\`) takes one lock.
        let key = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let lock = Arc::clone(self.locks.lock_recover().entry(key).or_default());
        let _guard = lock.lock_recover();
        f()
    }

    /// Fetches unless the last fetch of this checkout was under
    /// [`FETCH_INTERVAL`] before `now`; returns whether it fetched. A failed
    /// fetch does not start a new interval.
    pub fn fetch(&self, cwd: &Path, now: Instant) -> Result<bool> {
        let due = |last: Option<&Instant>| {
            last.is_none_or(|last| now.saturating_duration_since(*last) >= FETCH_INTERVAL)
        };
        if !due(self.last(cwd).as_ref()) {
            return Ok(false);
        }
        self.mutate(cwd, || {
            // Another caller may have fetched while this one waited.
            if !due(self.last(cwd).as_ref()) {
                return Ok(false);
            }
            run(cwd, &["fetch", "--prune"])?;
            let key = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
            self.last_fetch.lock_recover().insert(key, now);
            Ok(true)
        })
    }

    /// Takes the turn to ask `cwd`'s remote whether it moved: `true` and the interval starts
    /// at `now`, or `false` under [`REMOTE_CHECK_INTERVAL`] after the last turn, however many
    /// Terminals ask.
    pub(crate) fn claim_remote_check(&self, cwd: &Path, now: Instant) -> bool {
        let key = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let mut last = self.last_remote_check.lock_recover();
        let due = last
            .get(&key)
            .is_none_or(|at| now.saturating_duration_since(*at) >= REMOTE_CHECK_INTERVAL);
        if due {
            last.insert(key, now);
        }
        due
    }

    fn last(&self, cwd: &Path) -> Option<Instant> {
        let key = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        self.last_fetch.lock_recover().get(&key).copied()
    }
}

/// A read-only Git invocation: hooks off, hardening on.
pub(crate) fn run(cwd: &Path, args: &[&str]) -> Result<String> {
    run_with_env(cwd, args, &[])
}

pub(crate) fn run_with_env(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    GitCommand::read_only(cwd)
        .args(args)
        .envs(env.iter().copied())
        .run()
}

/// A Git invocation the user asked for (commit, checkout, pull, push, clone):
/// their hooks and helpers run, as in a terminal. Hardening stays on.
pub(crate) fn run_user(cwd: &Path, args: &[&str]) -> Result<String> {
    GitCommand::user_initiated(cwd).args(args).run()
}

pub(crate) fn succeeds(cwd: &Path, args: &[&str]) -> bool {
    run(cwd, args).is_ok()
}

/// The longest base branch name accepted from the UI.
const MAX_BRANCH_NAME: usize = 255;

/// A branch name from the UI, checked against the rules of
/// `git check-ref-format --branch` that matter here: nothing that Git could read
/// as an option, a range, a reflog entry or a revision expression.
pub(crate) fn valid_branch_name(name: &str) -> Result<&str> {
    let ok = !name.is_empty()
        && name.len() <= MAX_BRANCH_NAME
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && name != "@"
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains("//")
        && !name.contains("/.")
        && !name.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        });
    if ok {
        Ok(name)
    } else {
        Err(Error::Git(format!(
            "{:?} is not a valid branch name.",
            name.chars().take(64).collect::<String>()
        )))
    }
}

/// How many commits the local branch `head` has beyond `base`, preferring the base's
/// remote-tracking branch; `None` when neither exists locally, so the caller cannot tell.
/// Both names must already be valid branch names.
pub(crate) fn commits_beyond(cwd: &Path, head: &str, base: &str) -> Option<u32> {
    let reference = base_reference(cwd, base)?;
    count(cwd, &format!("{reference}..refs/heads/{head}"))
}

/// `origin/<base>` when it exists locally, else the local `base`, else `None`.
pub(crate) fn base_reference(cwd: &Path, base: &str) -> Option<String> {
    [
        format!("refs/remotes/origin/{base}"),
        format!("refs/heads/{base}"),
    ]
    .into_iter()
    .find(|name| ref_exists(cwd, name))
}

fn count(cwd: &Path, range: &str) -> Option<u32> {
    run(cwd, &["rev-list", "--count", range, "--"])
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Whether `branch` is one Oxide never opens a pull request from or pushes to unasked.
pub(crate) fn is_protected(branch: &str) -> bool {
    PROTECTED_BRANCHES.contains(&branch)
}

/// Local branches, most recently committed first.
pub(crate) fn local_branches(cwd: &Path) -> Result<Vec<String>> {
    Ok(run(
        cwd,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:lstrip=2)",
            "refs/heads/",
        ],
    )?
    .lines()
    .filter(|name| !name.is_empty())
    .map(str::to_owned)
    .collect())
}

/// A valid branch name from the UI that names an existing local branch.
pub(crate) fn existing_local_branch(cwd: &Path, name: &str) -> Result<String> {
    let name = valid_branch_name(name)?;
    if ref_exists(cwd, &format!("refs/heads/{name}")) {
        Ok(name.to_string())
    } else {
        Err(Error::Git(format!("There is no local branch `{name}`.")))
    }
}

/// Pushes the local branch `branch` to the same name on `origin` and tracks it, without
/// checking it out, unless `origin` already has all of it. There is no force: a rejected
/// push stays rejected. Refuses a protected branch and one
/// that has diverged from `origin`. `branch` must be an existing, valid branch name.
/// A `pre-push` hook runs with HEAD on the checked-out branch, not on the pushed `branch`.
pub(crate) fn push_branch_if_needed(cwd: &Path, branch: &str) -> Result<()> {
    if is_protected(branch) {
        return Err(Error::Git(format!(
            "`{branch}` is protected; push a new branch instead."
        )));
    }
    if !needs_push(cwd, branch) {
        return Ok(());
    }
    let local = format!("refs/heads/{branch}");
    let remote = format!("refs/remotes/origin/{branch}");
    if ref_exists(cwd, &remote) && count(cwd, &format!("{local}..{remote}")).unwrap_or(0) > 0 {
        return Err(Error::Git(format!(
            "`{branch}` is behind and ahead of `origin/{branch}`. Pull (fast-forward) before pushing."
        )));
    }
    run_user(cwd, &["push", "-u", "origin", &format!("{local}:{local}")])?;
    Ok(())
}

/// Whether `origin`, as last fetched, misses commits of the local branch `branch` or the whole
/// branch. `branch` must be an existing, valid branch name.
pub(crate) fn needs_push(cwd: &Path, branch: &str) -> bool {
    let remote = format!("refs/remotes/origin/{branch}");
    !ref_exists(cwd, &remote)
        || count(cwd, &format!("{remote}..refs/heads/{branch}")).unwrap_or(1) > 0
}

/// The checked-out branch name, or `None` while HEAD is detached.
/// Uses `symbolic-ref` rather than `git status` so untracked files are never scanned.
pub(crate) fn current_branch(cwd: &Path) -> Result<Option<String>> {
    match run(cwd, &["symbolic-ref", "--short", "-q", "HEAD"]) {
        Ok(name) => {
            let trimmed = name.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
        }
        Err(err) => {
            // `symbolic-ref -q` exits 1 with empty output when HEAD is detached.
            if succeeds(cwd, &["rev-parse", "--git-dir"]) {
                Ok(None)
            } else {
                Err(err)
            }
        }
    }
}

pub(crate) fn ref_exists(cwd: &Path, name: &str) -> bool {
    succeeds(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{name}^{{commit}}"),
        ],
    )
}

/// Lines added and removed by the uncommitted changes in the checkout at `cwd`: tracked files
/// against HEAD (against the empty tree before the first commit), plus every line of the
/// `untracked` files, relative paths from `git status`. Binary and oversized files count none.
pub(crate) fn uncommitted_lines(
    cwd: &Path,
    has_head: bool,
    untracked: &[String],
) -> Result<(u32, u32)> {
    let (mut added, mut removed) = (0u32, 0u32);
    let base = if has_head {
        "HEAD".to_string()
    } else {
        // No commits yet: diff against the empty tree.
        run(cwd, &["hash-object", "-t", "tree", "--stdin"]).unwrap_or_default()
    };
    if !base.trim().is_empty() {
        let numstat = run(
            cwd,
            &[
                "--no-optional-locks",
                // Plumbing: unlike `git diff`, it never refreshes and rewrites the index, which
                // would race the user's own `git add` for `index.lock`.
                "diff-index",
                "--numstat",
                "--no-renames",
                base.trim(),
                "--",
            ],
        )?;
        for line in numstat.lines() {
            let mut cols = line.split('\t');
            // Binary files report `-`.
            added = added.saturating_add(cols.next().and_then(|n| n.parse().ok()).unwrap_or(0));
            removed = removed.saturating_add(cols.next().and_then(|n| n.parse().ok()).unwrap_or(0));
        }
    }
    use rayon::prelude::*;

    let new_lines = untracked
        .par_iter()
        .map(|p| count_lines(&cwd.join(p)))
        .reduce(|| 0, u32::saturating_add);
    Ok((added.saturating_add(new_lines), removed))
}

/// Lines in a text file, as `git diff` counts them; 0 for binary, oversized
/// or unreadable files.
fn count_lines(path: &Path) -> u32 {
    let read = || -> std::io::Result<Option<u32>> {
        // Symlinks may point outside the checkout; never read through them.
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() > MAX_COUNTED_BYTES {
            return Ok(None);
        }
        let file = File::open(path)?;
        let mut bytes = Vec::with_capacity(meta.len().min(MAX_COUNTED_BYTES) as usize);
        file.take(MAX_COUNTED_BYTES).read_to_end(&mut bytes)?;
        if bytes[..bytes.len().min(8000)].contains(&0) {
            return Ok(None);
        }
        let newlines = bytes.iter().filter(|b| **b == b'\n').count() as u32;
        let unterminated = bytes.last().is_some_and(|b| *b != b'\n');
        Ok(Some(newlines + u32::from(unterminated)))
    };
    read().ok().flatten().unwrap_or(0)
}

impl Core {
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
    /// [`REMOTE_CHECK_INTERVAL`] per checkout. Returns whether it fetched.
    pub fn check_terminal_branch_remote(&self, terminal_id: u32) -> Result<bool> {
        self.check_terminal_branch_remote_at(terminal_id, Instant::now())
    }

    /// Like [`Core::check_terminal_branch_remote`], with the current time injected.
    pub fn check_terminal_branch_remote_at(&self, terminal_id: u32, now: Instant) -> Result<bool> {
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
        let session = self.terminal(terminal_id)?;
        if let Some(ssh) = session.summary.ssh.clone() {
            let root_str = root.to_string_lossy();
            return branch::remote_switchable(&root_str, &|cmd| {
                self.exec_ssh_command_bounded(
                    &ssh.connection_key,
                    cmd,
                    256 * 1024,
                    Duration::from_secs(3),
                )
            });
        }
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
        if let Some(ssh) = session.summary.ssh.clone() {
            let root_str = root.to_string_lossy();
            let result = branch::remote_switch(&root_str, name, &|cmd| {
                self.exec_ssh_command_bounded(
                    &ssh.connection_key,
                    cmd,
                    64 * 1024,
                    Duration::from_secs(10),
                )
            });
            session.branch.refresh();
            return result;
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

    /// `git fetch`, skipped when the last one was under [`FETCH_INTERVAL`] ago.
    /// Returns whether it fetched.
    pub fn fetch_project(&self, project_id: u32) -> Result<bool> {
        self.fetch_project_at(project_id, Instant::now())
    }

    /// Like [`Core::fetch_project`], with the current time injected.
    pub fn fetch_project_at(&self, project_id: u32, now: Instant) -> Result<bool> {
        // A folder the user has not acted in yet is not contacted: its own configuration may
        // name what a fetch would run.
        if !self.project_acted_upon(project_id)? {
            return Ok(false);
        }
        let checkout = self.main_checkout(project_id)?;
        self.git.fetch(&checkout, now)
    }

    /// The branch checked out in `folder`; `None` when detached or not a repository.
    pub fn folder_branch(&self, folder: &Path) -> Option<String> {
        current_branch(folder).ok().flatten()
    }

    pub(crate) fn main_checkout(&self, project_id: u32) -> Result<PathBuf> {
        Ok(PathBuf::from(self.checkout_path(project_id)?))
    }

    /// Read-only per-file Git working-tree statuses for a Project's main checkout.
    ///
    /// Returns an empty map when the folder is not a Git repository.
    pub fn git_file_statuses(&self, project_id: u32) -> Result<HashMap<String, GitFileStatus>> {
        let checkout = self.main_checkout(project_id)?;
        Ok(git_file_statuses_at(&checkout))
    }

    /// Read-only `HEAD` baseline content for `rel_path` in a Project's main checkout.
    ///
    /// Returns `Ok(None)` when the repository has no `HEAD`, the file is untracked,
    /// binary, oversized, or outside a Git repository.
    pub fn git_head_content(&self, project_id: u32, rel_path: &str) -> Result<Option<String>> {
        let checkout = self.main_checkout(project_id)?;
        git_head_content_at(&checkout, rel_path)
    }

    /// Read-only per-file diff hunks against `HEAD` for `rel_path` in a Project's main checkout.
    pub fn git_diff_hunks(&self, project_id: u32, rel_path: &str) -> Result<Vec<GitDiffHunk>> {
        let checkout = self.main_checkout(project_id)?;
        git_diff_hunks_at(&checkout, rel_path)
    }
}

/// Per-file Git working-tree status used by the Files view and file tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitFileStatus {
    Conflicted,
    Modified,
    Added,
    Deleted,
    Untracked,
    Ignored,
}

impl GitFileStatus {
    /// Short single-character status badge shown in the Files view and open tabs.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Conflicted => "!",
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Untracked => "U",
            Self::Ignored => "",
        }
    }

    /// Bubble-up priority for parent folders (higher wins; `Ignored` does not bubble).
    pub fn folder_priority(self) -> u8 {
        match self {
            Self::Conflicted => 5,
            Self::Modified => 4,
            Self::Added => 3,
            Self::Deleted => 2,
            Self::Untracked => 1,
            Self::Ignored => 0,
        }
    }
}

/// Classification of a diff hunk returned by [`git_diff_hunks_at`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitDiffHunkKind {
    Added,
    Modified,
    Deleted,
}

/// A single diff hunk against `HEAD` returned by [`git_diff_hunks_at`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDiffHunk {
    pub kind: GitDiffHunkKind,
    /// 0-based start line in `HEAD`.
    pub old_start: usize,
    /// Original lines from `HEAD` (without trailing `\r` or `\n`).
    pub old_lines: Vec<String>,
    /// 0-based start line in the working tree (anchor line for deletions).
    pub new_start: usize,
    /// Current working-tree lines (empty for deletions).
    pub new_lines: Vec<String>,
}

/// Normalizes a relative path for Git pathspecs and cross-platform map keys.
///
/// Rejects absolute paths, Windows drive prefixes, empty paths, and `..` traversal
/// segments per ADR-0016.
fn normalize_git_rel_path(rel_path: &str) -> Result<String> {
    let trimmed = rel_path.replace('\\', "/");
    let trimmed = trimmed.trim_start_matches("./");
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\0')
        || (trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':')
    {
        return Err(Error::Git(format!("invalid relative path: {rel_path}")));
    }
    let parts: Vec<&str> = trimmed
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return Err(Error::Git(format!("invalid relative path: {rel_path}")));
    }
    Ok(parts.join("/"))
}

/// Parses `git status --porcelain=v1 -z --ignored=matching --untracked-files=all`.
///
/// Handles spaces, unicode, renames/copies (`R  new\0old\0`), conflicts, untracked,
/// ignored paths (stripping trailing `/` on ignored directories), and normalizes `\` to `/`.
pub fn parse_porcelain_z_status(output: &str) -> HashMap<String, GitFileStatus> {
    let mut map = HashMap::new();
    let mut entries = output.split('\0').filter(|s| !s.is_empty());
    while let Some(entry) = entries.next() {
        let bytes = entry.as_bytes();
        if bytes.len() < 4 || bytes[2] != b' ' {
            continue;
        }
        let x = bytes[0];
        let y = bytes[1];
        let raw_path = &entry[3..];

        // Renames and copies consume an extra NUL-terminated origin path entry.
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let _orig = entries.next();
        }

        let status = classify_porcelain_xy(x, y);
        let Some(status) = status else {
            continue;
        };

        let normalized = raw_path
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string();
        if normalized.is_empty() {
            continue;
        }
        map.entry(normalized)
            .and_modify(|existing: &mut GitFileStatus| {
                if status.folder_priority() > existing.folder_priority() {
                    *existing = status;
                }
            })
            .or_insert(status);
    }
    map
}

fn classify_porcelain_xy(x: u8, y: u8) -> Option<GitFileStatus> {
    match (x, y) {
        (b'?', b'?') => Some(GitFileStatus::Untracked),
        (b'!', b'!') => Some(GitFileStatus::Ignored),
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => Some(GitFileStatus::Conflicted),
        (b'M', _)
        | (_, b'M')
        | (b'R', _)
        | (_, b'R')
        | (b'C', _)
        | (_, b'C')
        | (b'T', _)
        | (_, b'T') => Some(GitFileStatus::Modified),
        (b'A', _) => Some(GitFileStatus::Added),
        (b'D', _) | (_, b'D') => Some(GitFileStatus::Deleted),
        _ => None,
    }
}

/// Parses `git diff -U0 --no-color --no-renames` output into structured hunks.
///
/// Strips trailing `\r` from `CRLF` lines so callers get clean logical lines on every OS.
pub fn parse_unified_diff_hunks(diff: &str) -> Vec<GitDiffHunk> {
    let mut hunks = Vec::new();
    let mut current: Option<GitDiffHunk> = None;

    for raw_line in diff.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(rest) = line.strip_prefix("@@ ") {
            if let Some(hunk) = current.take() {
                hunks.push(finalize_diff_hunk(hunk));
            }
            if let Some((old_start, new_start)) = parse_hunk_header(rest) {
                current = Some(GitDiffHunk {
                    kind: GitDiffHunkKind::Modified,
                    old_start,
                    old_lines: Vec::new(),
                    new_start,
                    new_lines: Vec::new(),
                });
            }
            continue;
        }
        if let Some(hunk) = current.as_mut() {
            if let Some(removed) = line.strip_prefix('-') {
                hunk.old_lines.push(removed.to_owned());
            } else if let Some(added) = line.strip_prefix('+') {
                hunk.new_lines.push(added.to_owned());
            } else if line.starts_with("diff --git ")
                && let Some(done) = current.take()
            {
                hunks.push(finalize_diff_hunk(done));
            }
        }
    }
    if let Some(hunk) = current.take() {
        hunks.push(finalize_diff_hunk(hunk));
    }
    hunks
}

fn finalize_diff_hunk(mut hunk: GitDiffHunk) -> GitDiffHunk {
    hunk.kind = match (hunk.old_lines.is_empty(), hunk.new_lines.is_empty()) {
        (true, false) => GitDiffHunkKind::Added,
        (false, true) => GitDiffHunkKind::Deleted,
        _ => GitDiffHunkKind::Modified,
    };
    hunk
}

/// Parses `-old_start[,old_count] +new_start[,new_count] @@` into 0-based start lines.
fn parse_hunk_header(rest: &str) -> Option<(usize, usize)> {
    let header = rest.split(" @@").next()?;
    let mut parts = header.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;

    let (old_start_1, old_count) = parse_hunk_range(old_part)?;
    let (new_start_1, new_count) = parse_hunk_range(new_part)?;

    let old_start = if old_count == 0 {
        old_start_1
    } else {
        old_start_1.saturating_sub(1)
    };
    let new_start = if new_count == 0 {
        new_start_1
    } else {
        new_start_1.saturating_sub(1)
    };
    Some((old_start, new_start))
}

fn parse_hunk_range(part: &str) -> Option<(usize, usize)> {
    if let Some((start, count)) = part.split_once(',') {
        Some((start.parse().ok()?, count.parse().ok()?))
    } else {
        Some((part.parse().ok()?, 1))
    }
}

/// Returns read-only per-file Git working-tree statuses for the repository at `cwd`.
///
/// Returns an empty map if `cwd` is not a Git repository or Git fails.
pub fn git_file_statuses_at(cwd: &Path) -> HashMap<String, GitFileStatus> {
    if !succeeds(cwd, &["rev-parse", "--git-dir"]) {
        return HashMap::new();
    }
    let Ok(output) = run(
        cwd,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "--untracked-files=all",
        ],
    ) else {
        return HashMap::new();
    };
    parse_porcelain_z_status(&output)
}

/// Returns the `HEAD` baseline text of `rel_path` in the repository at `cwd`.
///
/// Returns `Ok(None)` when `cwd` is not a Git repository, has no `HEAD` commit yet,
/// or `rel_path` is untracked, binary, or larger than [`MAX_COUNTED_BYTES`].
pub fn git_head_content_at(cwd: &Path, rel_path: &str) -> Result<Option<String>> {
    let normalized = normalize_git_rel_path(rel_path)?;
    if !succeeds(cwd, &["rev-parse", "--git-dir"]) {
        return Ok(None);
    }
    if !ref_exists(cwd, "HEAD") {
        return Ok(None);
    }
    let spec = format!("HEAD:{normalized}");
    let Ok(output) = run(cwd, &["show", &spec]) else {
        return Ok(None);
    };
    let bytes = output.as_bytes();
    if bytes.len() as u64 > MAX_COUNTED_BYTES || bytes[..bytes.len().min(8000)].contains(&0) {
        return Ok(None);
    }
    Ok(Some(output))
}

/// Computes read-only diff hunks for `rel_path` against `HEAD` (or empty tree before
/// the first commit) at `cwd`.
///
/// Untracked files return a single [`GitDiffHunkKind::Added`] hunk containing their lines.
/// Non-Git directories, binary files, and oversized files return an empty vector.
pub fn git_diff_hunks_at(cwd: &Path, rel_path: &str) -> Result<Vec<GitDiffHunk>> {
    let normalized = normalize_git_rel_path(rel_path)?;
    if !succeeds(cwd, &["rev-parse", "--git-dir"]) {
        return Ok(Vec::new());
    }
    let has_head = ref_exists(cwd, "HEAD");
    let base = if has_head {
        "HEAD".to_string()
    } else {
        run(cwd, &["hash-object", "-t", "tree", "--stdin"])
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    if !base.is_empty() {
        let diff = run(
            cwd,
            &[
                "--no-optional-locks",
                "diff",
                "-U0",
                "--no-color",
                "--no-renames",
                &base,
                "--",
                &normalized,
            ],
        )
        .unwrap_or_default();
        if !diff.trim().is_empty() {
            return Ok(parse_unified_diff_hunks(&diff));
        }
    }

    // If `git diff` produced nothing, check whether the file is untracked.
    let untracked_check = run(
        cwd,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            &normalized,
        ],
    )
    .unwrap_or_default();
    let is_untracked = parse_porcelain_z_status(&untracked_check)
        .get(&normalized)
        .is_some_and(|s| *s == GitFileStatus::Untracked);
    if !is_untracked {
        return Ok(Vec::new());
    }

    let Ok(full_path) = crate::files::resolve(cwd, &normalized) else {
        return Ok(Vec::new());
    };
    let Ok(meta) = std::fs::symlink_metadata(&full_path) else {
        return Ok(Vec::new());
    };
    if !meta.is_file() || meta.len() > MAX_COUNTED_BYTES {
        return Ok(Vec::new());
    }
    let Ok(file) = File::open(&full_path) else {
        return Ok(Vec::new());
    };
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_COUNTED_BYTES) as usize);
    if file
        .take(MAX_COUNTED_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Ok(Vec::new());
    }
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect();
    if text.ends_with('\n') && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    Ok(vec![GitDiffHunk {
        kind: GitDiffHunkKind::Added,
        old_start: 0,
        old_lines: Vec::new(),
        new_start: 0,
        new_lines: lines,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_z_with_spaces_renames_conflicts_and_ignored() {
        let sample = concat!(
            " M src/main.rs\0",
            "A  docs/new file.md\0",
            "R  src/renamed.rs\0src/old name.rs\0",
            "UU src/conflict.rs\0",
            "?? untracked dir/file.txt\0",
            "!! target/\0",
            " D src/deleted.rs\0",
        );
        let map = parse_porcelain_z_status(sample);
        assert_eq!(map.get("src/main.rs"), Some(&GitFileStatus::Modified));
        assert_eq!(map.get("docs/new file.md"), Some(&GitFileStatus::Added));
        assert_eq!(map.get("src/renamed.rs"), Some(&GitFileStatus::Modified));
        assert!(!map.contains_key("src/old name.rs"));
        assert_eq!(map.get("src/conflict.rs"), Some(&GitFileStatus::Conflicted));
        assert_eq!(
            map.get("untracked dir/file.txt"),
            Some(&GitFileStatus::Untracked)
        );
        assert_eq!(map.get("target"), Some(&GitFileStatus::Ignored));
        assert_eq!(map.get("src/deleted.rs"), Some(&GitFileStatus::Deleted));
    }

    #[test]
    fn normalizes_windows_backslashes_and_rejects_traversal() {
        assert_eq!(
            normalize_git_rel_path(r"src\nested\file.rs").unwrap(),
            "src/nested/file.rs"
        );
        assert!(normalize_git_rel_path("../secret").is_err());
        assert!(normalize_git_rel_path("/etc/passwd").is_err());
        assert!(normalize_git_rel_path(r"C:\Windows\system32").is_err());
        assert!(normalize_git_rel_path("").is_err());
    }

    #[test]
    fn parses_unified_diff_hunks_with_crlf() {
        let diff = concat!(
            "diff --git a/foo.txt b/foo.txt\r\n",
            "index 111..222 100644\r\n",
            "--- a/foo.txt\r\n",
            "+++ b/foo.txt\r\n",
            "@@ -2 +2 @@\r\n",
            "-old two\r\n",
            "+new two\r\n",
            "@@ -4 +4,2 @@\r\n",
            "+added a\r\n",
            "+added b\r\n",
            "@@ -6,2 +7,0 @@\r\n",
            "-gone 1\r\n",
            "-gone 2\r\n",
        );
        let hunks = parse_unified_diff_hunks(diff);
        assert_eq!(hunks.len(), 3);
        assert_eq!(hunks[0].kind, GitDiffHunkKind::Modified);
        assert_eq!(hunks[0].new_start, 1);
        assert_eq!(hunks[0].old_lines, vec!["old two"]);
        assert_eq!(hunks[0].new_lines, vec!["new two"]);

        assert_eq!(hunks[1].kind, GitDiffHunkKind::Added);
        assert_eq!(hunks[1].new_start, 3);
        assert_eq!(hunks[1].new_lines, vec!["added a", "added b"]);

        assert_eq!(hunks[2].kind, GitDiffHunkKind::Deleted);
        assert_eq!(hunks[2].new_start, 7);
        assert_eq!(hunks[2].old_lines, vec!["gone 1", "gone 2"]);
    }
}
