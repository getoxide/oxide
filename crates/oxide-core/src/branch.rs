//! The branch a Terminal's folder is on and how it stands against `origin`, kept up to date by
//! watching the repository's Git folder, so a checkout, commit, pull or fetch shows at once.

use crate::git::run;
use crossbeam_channel::{Receiver, Sender, select, unbounded};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use oxide_platform::diag;
use oxide_platform::sync::LockExt as _;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::HashSet;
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
}

/// Where a repository keeps its Git data: the checkout's own folder (HEAD, index) and the folder
/// shared by all its checkouts (refs); the same folder outside linked checkouts.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GitDirs {
    root: PathBuf,
    own: PathBuf,
    common: PathBuf,
}

/// Whether two folders are checkouts of one repository, linked worktrees included.
pub(crate) fn same_repository(a: &Path, b: &Path) -> bool {
    let common = |folder| dunce::canonicalize(git_dirs(folder)?.common).ok();
    common(a).is_some_and(|dir| common(b) == Some(dir))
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

/// Quotes a single argument for a remote POSIX shell, rejecting NUL bytes.
pub(crate) fn posix_shell_quote(arg: &str) -> crate::Result<String> {
    if arg.contains('\0') {
        return Err(crate::Error::Git(
            "Invalid NUL byte in remote argument.".into(),
        ));
    }
    Ok(format!("'{}'", arg.replace('\'', r"'\''")))
}

/// Parses `git status --porcelain=v2 -z --branch` output into a [`TerminalBranch`] and
/// returns the list of untracked file/directory entries for line counting.
fn parse_porcelain_v2_z(
    porcelain: &str,
    operation: Option<GitOperation>,
) -> (TerminalBranch, Vec<String>) {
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
        operation,
    };
    let mut has_counts = false;
    let mut untracked = Vec::new();
    for record in porcelain.split('\0').filter(|r| !r.is_empty()) {
        let Some(header) = record.strip_prefix("# ") else {
            // Every record that is not a header is a change; a rename's second path too.
            branch.dirty = true;
            if let Some(path) = record.strip_prefix("? ") {
                untracked.push(path.to_string());
            }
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
    // Git prints no counts for an upstream whose remote-tracking branch does not exist.
    branch.upstream_gone = branch.upstream.is_some() && !has_counts;
    (branch, untracked)
}

/// Parses `git diff --numstat` output into `(added, removed)` line totals.
fn parse_numstat_totals(numstat: &str) -> (u32, u32) {
    let (mut added, mut removed) = (0u32, 0u32);
    for line in numstat.lines() {
        let mut fields = line.split('\t');
        let a = fields
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let r = fields
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        added = added.saturating_add(a);
        removed = removed.saturating_add(r);
    }
    (added, removed)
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
        ],
    )
    .ok()?;
    let (mut branch, untracked) = parse_porcelain_v2_z(&porcelain, operation(&dirs.own));
    if branch.dirty {
        (branch.added, branch.removed) = crate::git::uncommitted_lines(
            root,
            branch.commit.is_some(),
            &untracked_files(root, untracked),
        )
        .unwrap_or((0, 0));
    }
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

/// Untracked files past this many are left out of the line count: counting runs at every
/// prompt, and a folder full of new files is rarely one to read line by line.
const MAX_UNTRACKED_FILES: usize = 500;

/// The untracked files behind `git status`'s entries, at most [`MAX_UNTRACKED_FILES`]. Status
/// follows the user's `status.showUntrackedFiles` and names a new folder once (`dir/`); its files
/// are listed one folder at a time, and listing stops at the limit.
fn untracked_files(root: &Path, entries: Vec<String>) -> Vec<String> {
    let mut files = Vec::new();
    for entry in entries {
        let left = MAX_UNTRACKED_FILES.saturating_sub(files.len());
        if left == 0 {
            break;
        }
        if !entry.ends_with('/') {
            files.push(entry);
            continue;
        }
        let pathspec = format!(":(literal){entry}");
        if let Ok(list) = run(
            root,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                &pathspec,
            ],
        ) {
            files.extend(
                list.split('\0')
                    .filter(|path| !path.is_empty())
                    .take(left)
                    .map(str::to_owned),
            );
        }
    }
    files
}

/// `origin/HEAD`'s target, else `main` or `master` when `origin` has one.
fn parse_default_branch(refs: &str) -> Option<String> {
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
    parse_default_branch(&refs)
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

struct BranchEntry {
    choice: BranchChoice,
    is_current: bool,
    committer_date: i64,
}

/// Sort key for [`switchable`]:
/// 0. Default branch (`main` / `master`)
/// 1. Currently checked-out branch
/// 2. Active switchable branches (local and remote-only), most recently committed first
/// 3. Branches checked out in another folder (blocked from switching)
/// 4. Branches whose upstream is gone (deleted on remote)
fn branch_sort_key<'a>(
    entry: &'a BranchEntry,
    default: Option<&str>,
) -> (u8, Reverse<i64>, bool, bool, &'a str) {
    let tier = if default == Some(entry.choice.name.as_str()) {
        0
    } else if entry.is_current {
        1
    } else if entry.choice.upstream_gone {
        4
    } else if entry.choice.checked_out_at.is_some() {
        3
    } else {
        2
    };
    (
        tier,
        Reverse(entry.committer_date),
        entry.choice.remote_only,
        entry.choice.upstream.is_none(),
        entry.choice.name.as_str(),
    )
}

/// Parses `git for-each-ref` local branch lines and `refs/remotes/origin/` lines into sorted
/// [`BranchChoice`] entries.
fn build_switchable_choices(
    local: &str,
    remote: &str,
    default: Option<String>,
    same_checkout: impl Fn(&str) -> bool,
) -> Vec<BranchChoice> {
    let mut entries: Vec<BranchEntry> = local
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next().unwrap_or_default();
            let upstream = fields.next().unwrap_or_default();
            let (upstream_gone, ahead, behind) = tracking(fields.next().unwrap_or_default());
            let at = fields.next().unwrap_or_default();
            let head = fields.next().unwrap_or_default();
            let committer_date = fields
                .next()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(0);
            let checked_out_at = (!at.is_empty() && !same_checkout(at)).then(|| at.to_string());
            (!name.is_empty()).then(|| BranchEntry {
                choice: BranchChoice {
                    checked_out_at,
                    name: name.to_string(),
                    upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
                    remote_only: false,
                    upstream_gone,
                    ahead,
                    behind,
                },
                is_current: head == "*",
                committer_date,
            })
        })
        .collect();
    let seen: HashSet<String> = entries.iter().map(|e| e.choice.name.clone()).collect();
    for line in remote.lines() {
        let mut fields = line.split('\t');
        let name = fields.next().unwrap_or_default();
        let committer_date = fields
            .next()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);
        if !name.is_empty() && name != "HEAD" && !seen.contains(name) {
            entries.push(BranchEntry {
                choice: BranchChoice {
                    name: name.to_string(),
                    upstream: None,
                    remote_only: true,
                    upstream_gone: false,
                    ahead: 0,
                    behind: 0,
                    checked_out_at: None,
                },
                is_current: false,
                committer_date,
            });
        }
    }
    let default = default.or_else(|| {
        ["main", "master"]
            .into_iter()
            .find(|name| entries.iter().any(|e| e.choice.name == *name))
            .map(str::to_owned)
    });
    entries.sort_by(|a, b| {
        branch_sort_key(a, default.as_deref()).cmp(&branch_sort_key(b, default.as_deref()))
    });
    entries.into_iter().map(|e| e.choice).collect()
}

/// The branches a checkout can switch to, ordered by importance and activity: the default
/// branch first, then the current branch, then active branches (both local and remote-only on
/// `origin`) by most recent commit, then branches open in another folder, then branches whose
/// upstream is gone.
pub(crate) fn switchable(root: &Path) -> crate::Result<Vec<BranchChoice>> {
    let local = run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=2)%09%(upstream:short)%09%(upstream:track,nobracket)%09%(worktreepath)%09%(HEAD)%09%(committerdate:unix)",
            "refs/heads/",
        ],
    )?;
    let remote = run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=3)%09%(committerdate:unix)",
            "refs/remotes/origin/",
        ],
    )?;
    Ok(build_switchable_choices(
        &local,
        &remote,
        default_branch(root),
        |at| same_folder(Path::new(at), root),
    ))
}

/// Whether two paths name the same folder, links resolved; equal paths when either is gone.
pub(crate) fn same_folder(a: &Path, b: &Path) -> bool {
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
    // Git 2.42 and later say "used by worktree", older ones "checked out".
    let elsewhere = message
        .split_once("is already used by worktree at ")
        .or_else(|| message.split_once("is already checked out at "));
    if let Some((_, at)) = elsewhere {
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
    // A branch only `origin` has is created from it by name, not by Git's guess, which another
    // remote with the same branch or `checkout.guess=false` would defeat.
    let tracked = format!("origin/{name}");
    let args: &[&str] = if local {
        &["switch", name]
    } else {
        &["switch", "--track", &tracked]
    };
    crate::git::run_user(root, args).map_err(|error| match error {
        crate::Error::Git(message) => crate::Error::Git(explain_switch_error(name, &message)),
        other => other,
    })?;
    Ok(())
}

/// Callback used by a remote [`BranchTracker`] to read the repository root and branch state
/// for a remote POSIX folder over an SSH exec channel.
pub(crate) type RemoteBranchReader =
    Arc<dyn Fn(&str) -> Option<(PathBuf, TerminalBranch)> + Send + Sync>;

/// Reads the branch of a remote POSIX folder using bounded `git` commands over SSH.
pub(crate) fn read_remote_with_dirs(
    folder: &str,
    exec: &dyn Fn(&str) -> crate::Result<String>,
) -> Option<(PathBuf, TerminalBranch)> {
    if !folder.starts_with('/') || folder.contains('\0') {
        return None;
    }
    let quoted_folder = posix_shell_quote(folder).ok()?;
    let dirs_out = exec(&format!(
        "git -C {quoted_folder} rev-parse --show-toplevel --git-dir --git-common-dir"
    ))
    .ok()?;
    let mut lines = dirs_out.lines().map(str::trim).filter(|l| !l.is_empty());
    let root_str = lines.next()?;
    let quoted_root = posix_shell_quote(root_str).ok()?;
    let root = PathBuf::from(root_str);

    let porcelain = exec(&format!(
        "git -C {quoted_root} --no-optional-locks status --porcelain=v2 -z --branch"
    ))
    .ok()?;
    if porcelain.is_empty() {
        return None;
    }
    // Check for in-progress merge/rebase/cherry-pick/revert/bisect via git-path.
    let op_out = exec(&format!(
        "git -C {quoted_root} rev-parse -q --verify REBASE_HEAD MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD BISECT_HEAD 2>/dev/null || true"
    ))
    .unwrap_or_default();
    let operation = if !op_out.trim().is_empty() {
        let which = exec(&format!(
            "for f in rebase-merge rebase-apply MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD BISECT_LOG; do p=$(git -C {quoted_root} rev-parse --git-path \"$f\" 2>/dev/null); [ -e \"$p\" ] && echo \"$f\" && break; done"
        ))
        .unwrap_or_default();
        match which.trim() {
            "rebase-merge" | "rebase-apply" => Some(GitOperation::Rebase),
            "MERGE_HEAD" => Some(GitOperation::Merge),
            "CHERRY_PICK_HEAD" => Some(GitOperation::CherryPick),
            "REVERT_HEAD" => Some(GitOperation::Revert),
            "BISECT_LOG" => Some(GitOperation::Bisect),
            _ => None,
        }
    } else {
        None
    };

    let (mut branch, _untracked) = parse_porcelain_v2_z(&porcelain, operation);
    if branch.dirty {
        let diff_cmd = if branch.commit.is_some() {
            format!("git -C {quoted_root} --no-optional-locks diff --numstat HEAD --")
        } else {
            format!("git -C {quoted_root} --no-optional-locks diff --numstat --cached --")
        };
        if let Ok(numstat) = exec(&diff_cmd) {
            (branch.added, branch.removed) = parse_numstat_totals(&numstat);
        }
    }

    let refs = exec(&format!(
        "git -C {quoted_root} for-each-ref --format='%(refname)\t%(symref)' refs/remotes/origin/HEAD refs/remotes/origin/main refs/remotes/origin/master"
    ))
    .unwrap_or_default();
    branch.default_branch = parse_default_branch(&refs);
    if let Some(default) = &branch.default_branch
        && branch.commit.is_some()
        && branch.name.as_deref() != Some(default.as_str())
        && let Ok(quoted_ref) = posix_shell_quote(&format!("HEAD..refs/remotes/origin/{default}"))
    {
        branch.behind_default = exec(&format!(
            "git -C {quoted_root} rev-list --count {quoted_ref} --"
        ))
        .ok()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    }

    Some((root, branch))
}

/// Lists switchable branches in a remote repository over SSH.
pub(crate) fn remote_switchable(
    root: &str,
    exec: &dyn Fn(&str) -> crate::Result<String>,
) -> crate::Result<Vec<BranchChoice>> {
    let quoted_root = posix_shell_quote(root)?;
    let local = exec(&format!(
        "git -C {quoted_root} for-each-ref --format='%(refname:lstrip=2)\t%(upstream:short)\t%(upstream:track,nobracket)\t%(worktreepath)\t%(HEAD)\t%(committerdate:unix)' refs/heads/"
    ))?;
    let remote = exec(&format!(
        "git -C {quoted_root} for-each-ref --format='%(refname:lstrip=3)\t%(committerdate:unix)' refs/remotes/origin/"
    ))?;
    let refs = exec(&format!(
        "git -C {quoted_root} for-each-ref --format='%(refname)\t%(symref)' refs/remotes/origin/HEAD refs/remotes/origin/main refs/remotes/origin/master"
    ))
    .unwrap_or_default();
    Ok(build_switchable_choices(
        &local,
        &remote,
        parse_default_branch(&refs),
        |at| at == root,
    ))
}

/// Switches to `name` in a remote repository over SSH, returning a user-facing error on refusal.
pub(crate) fn remote_switch(
    root: &str,
    name: &str,
    exec: &dyn Fn(&str) -> crate::Result<String>,
) -> crate::Result<()> {
    let name = crate::git::valid_branch_name(name)?;
    let quoted_root = posix_shell_quote(root)?;
    let quoted_local_ref = posix_shell_quote(&format!("refs/heads/{name}"))?;
    let quoted_remote_ref = posix_shell_quote(&format!("refs/remotes/origin/{name}"))?;

    let local_exists = exec(&format!(
        "git -C {quoted_root} show-ref --verify --quiet {quoted_local_ref} && echo yes || true"
    ))?
    .trim()
        == "yes";
    let remote_exists = if local_exists {
        false
    } else {
        exec(&format!(
            "git -C {quoted_root} show-ref --verify --quiet {quoted_remote_ref} && echo yes || true"
        ))?
        .trim()
            == "yes"
    };
    if !local_exists && !remote_exists {
        return Err(crate::Error::Git(format!("There is no branch `{name}`.")));
    }

    let cmd = if local_exists {
        let quoted_name = posix_shell_quote(name)?;
        format!("git -C {quoted_root} switch {quoted_name}")
    } else {
        let quoted_tracked = posix_shell_quote(&format!("origin/{name}"))?;
        format!("git -C {quoted_root} switch --track {quoted_tracked}")
    };
    exec(&cmd).map_err(|error| match error {
        crate::Error::Git(message) => crate::Error::Git(explain_switch_error(name, &message)),
        crate::Error::SshHost(message) => crate::Error::Git(explain_switch_error(name, &message)),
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
        Self::spawn_tracker(folder, None)
    }

    /// Starts tracking a remote POSIX `folder` using `reader` over SSH.
    pub(crate) fn new_remote(folder: &str, reader: RemoteBranchReader) -> Self {
        Self::spawn_tracker(folder, Some(reader))
    }

    fn spawn_tracker(folder: &str, remote: Option<RemoteBranchReader>) -> Self {
        let (signals, receiver) = unbounded();
        let shared = Arc::new(Shared::default());
        *shared.folder.lock_recover() = folder.to_string();
        let thread_shared = Arc::clone(&shared);
        std::thread::spawn(move || track(&receiver, &thread_shared, remote.as_ref()));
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
fn track(signals: &Receiver<Signal>, shared: &Shared, remote: Option<&RemoteBranchReader>) {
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
        let (next_root, branch) = if let Some(reader) = remote {
            match reader(&folder) {
                Some((root, branch)) => (Some(root), Some(branch)),
                None => (None, None),
            }
        } else {
            let read = read_with_dirs(Path::new(&folder));
            let dirs = read.as_ref().map(|(dirs, _)| dirs.clone());
            if watched.as_ref().map(|(d, _)| d) != dirs.as_ref() {
                // Dropping the old watcher stops it.
                watched = dirs.and_then(|dirs| watch(&dirs, &changes).map(|w| (dirs, w)));
            }
            (
                read.as_ref().map(|(dirs, _)| dirs.root.clone()),
                read.map(|(_, branch)| branch),
            )
        };
        *shared.root.lock_recover() = next_root;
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
    // A repository on the reftable format keeps its refs there instead.
    let reftable = dirs.common.join("reftable");
    if reftable.is_dir() {
        paths.push((reftable, RecursiveMode::NonRecursive));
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
    fn an_older_git_saying_checked_out_reads_the_same() {
        assert!(
            explain_switch_error("x", "fatal: 'x' is already checked out at '/w/x'")
                .starts_with("`x` is already checked out in another folder: /w/x.")
        );
    }

    #[test]
    fn switchable_sort_orders_by_importance_and_activity() {
        fn entry(
            name: &str,
            committer_date: i64,
            is_current: bool,
            remote_only: bool,
            upstream: Option<&str>,
            upstream_gone: bool,
            checked_out_at: Option<&str>,
        ) -> BranchEntry {
            BranchEntry {
                choice: BranchChoice {
                    name: name.to_string(),
                    upstream: upstream.map(str::to_string),
                    remote_only,
                    upstream_gone,
                    ahead: 0,
                    behind: 0,
                    checked_out_at: checked_out_at.map(str::to_string),
                },
                is_current,
                committer_date,
            }
        }

        let mut entries = [
            entry(
                "stale-gone",
                500,
                false,
                false,
                Some("origin/stale-gone"),
                true,
                None,
            ),
            entry("old-local", 100, false, false, None, false, None),
            entry(
                "elsewhere",
                450,
                false,
                false,
                Some("origin/elsewhere"),
                false,
                Some("/wt/a"),
            ),
            entry("active-remote", 400, false, true, None, false, None),
            entry("current-wip", 200, true, false, None, false, None),
            entry("main", 50, false, false, Some("origin/main"), false, None),
            entry(
                "active-tracked",
                300,
                false,
                false,
                Some("origin/active-tracked"),
                false,
                None,
            ),
        ];

        entries.sort_by(|a, b| {
            branch_sort_key(a, Some("main")).cmp(&branch_sort_key(b, Some("main")))
        });

        let ordered: Vec<&str> = entries.iter().map(|e| e.choice.name.as_str()).collect();
        assert_eq!(
            ordered,
            vec![
                "main",
                "current-wip",
                "active-remote",
                "active-tracked",
                "old-local",
                "elsewhere",
                "stale-gone",
            ]
        );
    }
}
