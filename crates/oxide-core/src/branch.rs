//! The branch a Terminal's folder is on and how it stands against `origin`, kept up to date by
//! watching the repository's Git folder, so a checkout, commit, pull or fetch shows at once.

use crate::git::run;
use crossbeam_channel::{Receiver, Sender, select, unbounded};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use oxide_platform::diag;
use oxide_platform::sync::LockExt as _;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the tracker waits for the burst of file events one Git command makes to settle.
const SETTLE: Duration = Duration::from_millis(200);

/// A Git command that is half done and waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GitOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalBranch {
    /// The checked-out branch; `None` while HEAD is detached.
    pub name: Option<String>,
    /// HEAD's abbreviated commit; `None` before the first commit.
    pub commit: Option<String>,
    /// The default branch of `origin`: what `origin/HEAD` points at, else `main` or `master`
    /// when `origin` has one.
    pub default_branch: Option<String>,
    /// The branch's upstream, such as `origin/feat/x`.
    pub upstream: Option<String>,
    /// An upstream is set but its remote-tracking branch is gone: deleted on the remote.
    pub upstream_gone: bool,
    /// Commits the branch has beyond its upstream.
    pub ahead: u32,
    /// Commits the upstream has beyond the branch.
    pub behind: u32,
    /// Commits on `origin/<default>` that HEAD lacks; 0 on the default branch itself.
    pub behind_default: u32,
    /// Uncommitted changes, untracked files included.
    pub dirty: bool,
    /// Lines the uncommitted changes add, against HEAD: staged, unstaged and the lines of new
    /// files Git does not track yet.
    pub added: u32,
    /// Lines the uncommitted changes remove, against HEAD.
    pub removed: u32,
    pub operation: Option<GitOperation>,
    /// `origin` is a GitHub repository.
    pub on_github: bool,
}

/// Where a repository keeps its Git data: the checkout's own folder (HEAD, index) and the folder
/// shared by all its checkouts (refs); the same folder outside linked checkouts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GitDirs {
    root: PathBuf,
    own: PathBuf,
    common: PathBuf,
}

fn git_dirs(folder: &Path) -> Option<GitDirs> {
    let out = run(
        folder,
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--path-format=absolute",
            "--git-common-dir",
        ],
    )
    .ok()?;
    let mut lines = out.lines().map(PathBuf::from);
    Some(GitDirs {
        root: lines.next()?,
        own: lines.next()?,
        common: lines.next()?,
    })
}

/// The branch of the repository `folder` is in, with its Git folders, or `None` outside every
/// repository.
fn read_with_dirs(folder: &Path) -> Option<(GitDirs, TerminalBranch)> {
    let dirs = git_dirs(folder)?;
    let root = dirs.root.as_path();
    let porcelain = run(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=normal",
        ],
    )
    .ok()?;
    let mut branch = TerminalBranch {
        name: None,
        commit: None,
        default_branch: None,
        upstream: None,
        upstream_gone: false,
        ahead: 0,
        behind: 0,
        behind_default: 0,
        dirty: false,
        added: 0,
        removed: 0,
        operation: operation(&dirs.own),
        on_github: false,
    };
    let mut has_counts = false;
    let mut untracked = false;
    for record in porcelain.split('\0').filter(|r| !r.is_empty()) {
        let Some(header) = record.strip_prefix("# ") else {
            // Every record that is not a header is a change; a rename's second path too.
            branch.dirty = true;
            untracked |= record.starts_with("? ");
            continue;
        };
        match header.split_once(' ') {
            Some(("branch.oid", oid)) if oid != "(initial)" => {
                branch.commit = Some(oid.chars().take(7).collect());
            }
            Some(("branch.head", head)) if head != "(detached)" => {
                branch.name = Some(head.to_string());
            }
            Some(("branch.upstream", upstream)) => branch.upstream = Some(upstream.to_string()),
            Some(("branch.ab", ab)) => {
                has_counts = true;
                let mut counts = ab
                    .split(' ')
                    .map(|n| n.get(1..).and_then(|n| n.parse().ok()).unwrap_or(0));
                branch.ahead = counts.next().unwrap_or(0);
                branch.behind = counts.next().unwrap_or(0);
            }
            _ => {}
        }
    }
    if branch.dirty {
        (branch.added, branch.removed) =
            uncommitted_lines(root, branch.commit.is_some(), untracked);
    }
    // Git prints no counts for an upstream whose remote-tracking branch does not exist.
    branch.upstream_gone = branch.upstream.is_some() && !has_counts;
    branch.on_github = run(root, &["config", "--get", "remote.origin.url"])
        .is_ok_and(|url| is_github_url(url.trim()));
    branch.default_branch = default_branch(root);
    if let Some(default) = &branch.default_branch
        && branch.commit.is_some()
        && branch.name.as_deref() != Some(default.as_str())
    {
        branch.behind_default = run(
            root,
            &[
                "rev-list",
                "--count",
                &format!("HEAD..refs/remotes/origin/{default}"),
                "--",
            ],
        )
        .ok()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    }
    Some((dirs, branch))
}

/// The tree of a repository with nothing in it: what the first commit is compared with.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Untracked files past these are left out of the line count: a large or numerous new file is
/// rarely one to read line by line, and counting it would slow every prompt.
const MAX_UNTRACKED_FILES: usize = 500;
const MAX_UNTRACKED_BYTES: u64 = 1024 * 1024;

/// Lines added and removed by the uncommitted changes in the checkout at `root`: tracked files
/// against HEAD (or nothing, before the first commit), and the lines of untracked files, which
/// are all added. Binary files count no lines.
fn uncommitted_lines(root: &Path, has_head: bool, untracked: bool) -> (u32, u32) {
    let base = if has_head { "HEAD" } else { EMPTY_TREE };
    let (mut added, mut removed) = (0u32, 0u32);
    if let Ok(numstat) = run(
        root,
        &[
            "diff",
            "--numstat",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            base,
            "--",
        ],
    ) {
        for line in numstat.lines() {
            let mut fields = line.split('\t');
            // A binary file shows `-` for both counts.
            let plus = fields.next().and_then(|n| n.parse::<u32>().ok());
            let minus = fields.next().and_then(|n| n.parse::<u32>().ok());
            added = added.saturating_add(plus.unwrap_or(0));
            removed = removed.saturating_add(minus.unwrap_or(0));
        }
    }
    if untracked {
        added = added.saturating_add(untracked_lines(root));
    }
    (added, removed)
}

/// The lines of the files Git does not track and does not ignore, up to the limits above. Reads
/// regular files inside the checkout only; a link is not followed.
fn untracked_lines(root: &Path) -> u32 {
    let Ok(list) = run(root, &["ls-files", "--others", "--exclude-standard", "-z"]) else {
        return 0;
    };
    let mut lines = 0u32;
    for path in list
        .split('\0')
        .filter(|p| !p.is_empty())
        .take(MAX_UNTRACKED_FILES)
    {
        let path = root.join(path);
        let regular = std::fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_UNTRACKED_BYTES);
        let Some(bytes) = regular.then(|| std::fs::read(&path).ok()).flatten() else {
            continue;
        };
        lines = lines.saturating_add(count_lines(&bytes));
    }
    lines
}

/// Lines in a file as Git counts them: a last line without a newline counts too; a binary file
/// (one with a NUL byte) counts none.
fn count_lines(bytes: &[u8]) -> u32 {
    if bytes.contains(&0) {
        return 0;
    }
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    let last = usize::from(bytes.last().is_some_and(|&b| b != b'\n'));
    u32::try_from(newlines + last).unwrap_or(u32::MAX)
}

/// `origin/HEAD`'s target, else `main` or `master` when `origin` has one.
fn default_branch(root: &Path) -> Option<String> {
    let refs = run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%09%(symref)",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
            "refs/remotes/origin/master",
        ],
    )
    .ok()?;
    let mut found = Vec::new();
    for line in refs.lines() {
        let (name, target) = line.split_once('\t').unwrap_or((line, ""));
        if name == "refs/remotes/origin/HEAD" {
            if let Some(target) = target.strip_prefix("refs/remotes/origin/") {
                return Some(target.to_string());
            }
        } else if let Some(name) = name.strip_prefix("refs/remotes/origin/") {
            found.push(name.to_string());
        }
    }
    ["main", "master"]
        .into_iter()
        .find(|name| found.iter().any(|f| f == name))
        .map(str::to_owned)
}

/// The operation a Git folder shows to be under way, by the files Git leaves while it waits.
fn operation(git_dir: &Path) -> Option<GitOperation> {
    let has = |name: &str| git_dir.join(name).exists();
    if has("rebase-merge") || has("rebase-apply") {
        Some(GitOperation::Rebase)
    } else if has("MERGE_HEAD") {
        Some(GitOperation::Merge)
    } else if has("CHERRY_PICK_HEAD") {
        Some(GitOperation::CherryPick)
    } else if has("REVERT_HEAD") {
        Some(GitOperation::Revert)
    } else if has("BISECT_LOG") {
        Some(GitOperation::Bisect)
    } else {
        None
    }
}

/// Whether a remote URL names a repository on github.com, over HTTPS or SSH.
fn is_github_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
        .or_else(|| url.strip_prefix("git://"))
        .unwrap_or(url);
    // Drop credentials (`user@`, `x:token@`) before the host.
    let host_and_path = rest.rsplit_once('@').map_or(rest, |(_, after)| after);
    let host = host_and_path
        .split(['/', ':'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    host == "github.com" || host == "www.github.com"
}

/// Asks `origin` where `branches` are and says whether any differs from its remote-tracking
/// branch here, so a fetch has something to bring. Contacts the network; `false` when `origin`
/// cannot be reached, so a failed check never starts a fetch.
pub(crate) fn remote_moved(root: &Path, branches: &[&str]) -> bool {
    if branches.is_empty() {
        return false;
    }
    let mut args = vec!["ls-remote".to_string(), "--heads".into(), "origin".into()];
    args.extend(branches.iter().map(|b| format!("refs/heads/{b}")));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Ok(remote) = run(root, &args) else {
        return false;
    };
    branches.iter().any(|branch| {
        let wanted = format!("refs/heads/{branch}");
        let there = remote.lines().find_map(|line| {
            let (oid, name) = line.split_once('\t')?;
            (name == wanted).then(|| oid.to_string())
        });
        let here = run(
            root,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                &format!("refs/remotes/origin/{branch}"),
            ],
        )
        .ok()
        .map(|oid| oid.trim().to_string())
        .filter(|oid| !oid.is_empty());
        there != here
    })
}

/// A branch a checkout can switch to, with how it stands against its upstream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchChoice {
    pub name: String,
    /// Its upstream, such as `origin/feat/x`; `None` for a branch never published.
    pub upstream: Option<String>,
    /// Only `origin` has it; switching creates it locally.
    pub remote_only: bool,
    /// Its upstream was deleted on the remote.
    pub upstream_gone: bool,
    /// Commits beyond its upstream, as of the last fetch.
    pub ahead: u32,
    /// Commits its upstream has beyond it, as of the last fetch.
    pub behind: u32,
    /// Another checkout of the repository has it checked out, at this folder; Git lets one
    /// branch be checked out in one place only.
    pub checked_out_at: Option<String>,
}

/// Reads `%(upstream:track,nobracket)`: `ahead 1, behind 2`, `gone` or nothing.
fn tracking(track: &str) -> (bool, u32, u32) {
    let (mut ahead, mut behind) = (0, 0);
    for part in track.split(", ") {
        match part.split_once(' ') {
            Some(("ahead", n)) => ahead = n.parse().unwrap_or(0),
            Some(("behind", n)) => behind = n.parse().unwrap_or(0),
            _ => {}
        }
    }
    (track == "gone", ahead, behind)
}

/// The branches a checkout can switch to: its local branches, most recently committed first, then
/// the branches only `origin` has, which `git switch` creates locally, tracking `origin`.
pub(crate) fn switchable(root: &Path) -> crate::Result<Vec<BranchChoice>> {
    let local = run(
        root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:lstrip=2)%09%(upstream:short)%09%(upstream:track,nobracket)%09%(worktreepath)",
            "refs/heads/",
        ],
    )?;
    let mut names: Vec<BranchChoice> = local
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next().unwrap_or_default();
            let upstream = fields.next().unwrap_or_default();
            let (upstream_gone, ahead, behind) = tracking(fields.next().unwrap_or_default());
            let at = fields.next().unwrap_or_default();
            let checked_out_at =
                (!at.is_empty() && !same_folder(Path::new(at), root)).then(|| at.to_string());
            (!name.is_empty()).then(|| BranchChoice {
                checked_out_at,
                name: name.to_string(),
                upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
                remote_only: false,
                upstream_gone,
                ahead,
                behind,
            })
        })
        .collect();
    let remote = run(
        root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:lstrip=3)",
            "refs/remotes/origin/",
        ],
    )?;
    for name in remote.lines() {
        if !name.is_empty() && name != "HEAD" && !names.iter().any(|n| n.name == name) {
            names.push(BranchChoice {
                name: name.to_string(),
                upstream: None,
                remote_only: true,
                upstream_gone: false,
                ahead: 0,
                behind: 0,
                checked_out_at: None,
            });
        }
    }
    // The default branch leads, whatever was committed last.
    let default = default_branch(root).or_else(|| {
        ["main", "master"]
            .into_iter()
            .find(|name| names.iter().any(|n| n.name == *name))
            .map(str::to_owned)
    });
    if let Some(at) = default.and_then(|d| names.iter().position(|n| n.name == d)) {
        let first = names.remove(at);
        names.insert(0, first);
    }
    Ok(names)
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Git's refusal to switch, said in the user's terms: what stopped it and what to do.
fn explain_switch_error(name: &str, message: &str) -> String {
    let plain = message
        .lines()
        .map(|line| {
            line.trim_start_matches("fatal: ")
                .trim_start_matches("error: ")
        })
        .collect::<Vec<_>>()
        .join(" ");
    if let Some((_, at)) = message.split_once("is already used by worktree at ") {
        let folder = at
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .trim_matches('\'');
        format!(
            "`{name}` is already checked out in another folder: {folder}. Open a Terminal there, or switch that folder to another branch first."
        )
    } else if message.contains("would be overwritten by checkout") {
        format!(
            "Your uncommitted changes would be overwritten by `{name}`. Commit or stash them, then switch."
        )
    } else if message.contains("resolve your current index first")
        || message.contains("is in progress")
        || message.contains("you need to resolve")
    {
        "A merge, rebase or cherry-pick is waiting. Finish or abort it, then switch.".to_string()
    } else {
        plain
    }
}

/// Checks out `name` in the checkout at `root`: a local branch, or a branch only `origin` has,
/// which becomes a local branch tracking it. Refuses an invalid name and one that names neither.
/// Starts `git` with the user's hooks, as the same command typed in a terminal would; Git
/// itself refuses when uncommitted changes would be overwritten.
pub(crate) fn switch(root: &Path, name: &str) -> crate::Result<()> {
    let name = crate::git::valid_branch_name(name)?;
    let local = crate::git::ref_exists(root, &format!("refs/heads/{name}"));
    if !local && !crate::git::ref_exists(root, &format!("refs/remotes/origin/{name}")) {
        return Err(crate::Error::Git(format!("There is no branch `{name}`.")));
    }
    crate::git::run_user(root, &["switch", name]).map_err(|error| match error {
        crate::Error::Git(message) => crate::Error::Git(explain_switch_error(name, &message)),
        other => other,
    })?;
    Ok(())
}

enum Signal {
    /// The shell is in this folder now, or ran a command there.
    Look(String),
}

/// One Terminal's branch, worked out again when its shell reports a folder and whenever the Git
/// folder of its repository changes, and sent to every subscriber each time it changes.
pub struct BranchTracker {
    signals: Sender<Signal>,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    current: Mutex<Option<TerminalBranch>>,
    /// The root of the repository the Terminal is in, for the remote check.
    root: Mutex<Option<PathBuf>>,
    folder: Mutex<String>,
    subscribers: Mutex<Vec<Sender<Option<TerminalBranch>>>>,
}

impl BranchTracker {
    /// Starts tracking `folder`; the first look happens on the tracker's own thread.
    pub fn new(folder: &str) -> Self {
        let (signals, receiver) = unbounded();
        let shared = Arc::new(Shared::default());
        *shared.folder.lock_recover() = folder.to_string();
        let thread_shared = Arc::clone(&shared);
        std::thread::spawn(move || track(&receiver, &thread_shared));
        let tracker = Self { signals, shared };
        tracker.look(folder);
        tracker
    }

    /// The shell reported `folder`: at a prompt or at the end of a command, which may have
    /// changed the repository without touching its Git folder (an edited file).
    pub fn look(&self, folder: &str) {
        diag::best_effort(
            "branch signal",
            self.signals.send(Signal::Look(folder.to_string())),
        );
    }

    /// Works the branch out again in the current folder.
    pub fn refresh(&self) {
        let folder = self.shared.folder.lock_recover().clone();
        self.look(&folder);
    }

    pub fn current(&self) -> Option<TerminalBranch> {
        self.shared.current.lock_recover().clone()
    }

    /// The root of the repository the Terminal is in, as of the last look.
    pub fn root(&self) -> Option<PathBuf> {
        self.shared.root.lock_recover().clone()
    }

    /// A stream of branches: the current one at once, then each change.
    pub fn subscribe(&self) -> Receiver<Option<TerminalBranch>> {
        let (tx, rx) = unbounded();
        let current = self.shared.current.lock_recover();
        if tx.send(current.clone()).is_ok() {
            self.shared.subscribers.lock_recover().push(tx);
        }
        rx
    }
}

/// The tracker's thread: until every `Sender<Signal>` is gone, waits for a folder report or a
/// change in the watched Git folder, lets the burst settle, and works the branch out again.
fn track(signals: &Receiver<Signal>, shared: &Shared) {
    let (changes, changed) = unbounded::<()>();
    let mut watched: Option<(GitDirs, RecommendedWatcher)> = None;
    loop {
        select! {
            recv(signals) -> signal => match signal {
                Ok(Signal::Look(folder)) => *shared.folder.lock_recover() = folder,
                Err(_) => return,
            },
            recv(changed) -> _ => {}
        }
        // One checkout or fetch writes many files; take them as one change.
        loop {
            select! {
                recv(signals) -> signal => match signal {
                    Ok(Signal::Look(folder)) => *shared.folder.lock_recover() = folder,
                    Err(_) => return,
                },
                recv(changed) -> _ => {}
                default(SETTLE) => break,
            }
        }
        let folder = shared.folder.lock_recover().clone();
        let read = read_with_dirs(Path::new(&folder));
        let dirs = read.as_ref().map(|(dirs, _)| dirs.clone());
        if watched.as_ref().map(|(d, _)| d) != dirs.as_ref() {
            // Dropping the old watcher stops it.
            watched = dirs.and_then(|dirs| watch(&dirs, &changes).map(|w| (dirs, w)));
        }
        *shared.root.lock_recover() = read.as_ref().map(|(dirs, _)| dirs.root.clone());
        let branch = read.map(|(_, branch)| branch);
        let mut current = shared.current.lock_recover();
        if *current == branch {
            continue;
        }
        *current = branch.clone();
        shared
            .subscribers
            .lock_recover()
            .retain(|sender| sender.send(branch.clone()).is_ok());
    }
}

/// Watches the files a branch is read from: the checkout's Git folder itself (HEAD, the index,
/// the files of a merge or rebase), and the shared refs. Never `objects/` or `logs/`, which a
/// large repository fills with thousands of folders. `None` when the system refuses.
fn watch(dirs: &GitDirs, changes: &Sender<()>) -> Option<RecommendedWatcher> {
    let changes = changes.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if matters(&event) {
            // The tracker is gone when this fails; the watcher is about to be dropped with it.
            diag::best_effort("branch change", changes.send(()));
        }
    })
    .ok()?;
    let mut paths = vec![
        (dirs.own.clone(), RecursiveMode::NonRecursive),
        (dirs.common.join("refs"), RecursiveMode::Recursive),
    ];
    if dirs.common != dirs.own {
        paths.push((dirs.common.clone(), RecursiveMode::NonRecursive));
    }
    for (path, mode) in paths {
        if let Err(error) = watcher.watch(&path, mode) {
            diag::best_effort::<(), _>("watch git folder", Err(error));
        }
    }
    Some(watcher)
}

/// A file event that can change the branch: a write, a creation, a removal or a rename, of a
/// file other than a lock Git takes while it works.
fn matters(event: &notify::Event) -> bool {
    !matches!(event.kind, EventKind::Access(_))
        && event.paths.iter().any(|path| {
            let lock = path.extension().is_some_and(|ext| ext == "lock");
            let inside = |dir: &str| path.components().any(|c| c.as_os_str() == dir);
            !lock && !inside("objects") && !inside("logs")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_counted_as_git_counts_them() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"a"), 1);
        assert_eq!(count_lines(b"a\nb\n"), 2);
        assert_eq!(count_lines(b"a\nb"), 2);
        assert_eq!(count_lines(b"\x89PNG\0\n\n"), 0, "binary");
    }

    #[test]
    fn switch_errors_say_what_stopped_git_and_what_to_do() {
        assert_eq!(
            explain_switch_error(
                "feat/x",
                "fatal: 'feat/x' is already used by worktree at '/w/feat-x'"
            ),
            "`feat/x` is already checked out in another folder: /w/feat-x. Open a Terminal there, or switch that folder to another branch first."
        );
        assert!(
            explain_switch_error(
                "b",
                "error: Your local changes to the following files would be overwritten by checkout:\n\ta.txt\nPlease commit your changes or stash them before you switch branches.\nAborting"
            )
            .starts_with("Your uncommitted changes would be overwritten by `b`.")
        );
        assert_eq!(
            explain_switch_error("b", "fatal: something else"),
            "something else"
        );
    }

    #[test]
    fn upstream_tracking_reads_ahead_behind_and_gone() {
        assert_eq!(tracking(""), (false, 0, 0));
        assert_eq!(tracking("gone"), (true, 0, 0));
        assert_eq!(tracking("ahead 2"), (false, 2, 0));
        assert_eq!(tracking("behind 3"), (false, 0, 3));
        assert_eq!(tracking("ahead 1, behind 4"), (false, 1, 4));
    }

    #[test]
    fn github_urls_are_recognised_over_https_and_ssh_with_or_without_credentials() {
        for url in [
            "https://github.com/getoxide/oxide.git",
            "git@github.com:getoxide/oxide.git",
            "ssh://git@github.com/getoxide/oxide",
            "https://user:x@github.com/o/r",
            "https://GitHub.com/o/r",
        ] {
            assert!(is_github_url(url), "{url}");
        }
        for url in [
            "https://gitlab.com/o/r.git",
            "git@example.com:o/r.git",
            "https://github.com.evil.example/o/r",
            "/srv/repos/r.git",
            "",
        ] {
            assert!(!is_github_url(url), "{url}");
        }
    }
}
