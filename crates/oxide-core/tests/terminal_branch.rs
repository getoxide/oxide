//! A Terminal shows the branch of the repository it is in and keeps it current: at each prompt,
//! and when the repository's Git folder changes underneath it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; fixtures start their own repositories"
)]
mod support;

use crossbeam_channel::Receiver;
use oxide_core::{Core, GitOperation, ShellKind, TerminalBranch, TerminalSettings};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

struct Fixture {
    tmp: TempDir,
    core: Core,
    work: PathBuf,
    remote: PathBuf,
}

/// A checkout on `main`, cloned from a local bare remote and pushed to it.
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let remote = root.join("remote.git");
    git(root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    let work = root.join("work");
    git(
        root,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["checkout", "-q", "-b", "main"]);
    std::fs::write(work.join("a.txt"), "one\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-qm", "init"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    let home = root.join("user");
    std::fs::create_dir_all(&home).unwrap();
    let core = Core::open_with_user_home(root.join("oxide"), &home).unwrap();
    core.set_terminal_settings(TerminalSettings {
        shell: if cfg!(windows) {
            ShellKind::Default
        } else {
            ShellKind::Bash
        },
        load_user_config: false,
        ..Default::default()
    })
    .unwrap();
    Fixture {
        tmp,
        core,
        work,
        remote,
    }
}

/// Waits for a branch the test expects, skipping the ones on the way to it.
fn wait_branch(
    branches: &Receiver<Option<TerminalBranch>>,
    what: &str,
    want: impl Fn(&Option<TerminalBranch>) -> bool,
) -> Option<TerminalBranch> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut last = None;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match branches.recv_timeout(left) {
            Ok(branch) if want(&branch) => return branch,
            Ok(branch) => last = Some(branch),
            Err(_) => panic!("never saw {what}; last {last:?}"),
        }
    }
}

fn named(name: &str) -> impl Fn(&Option<TerminalBranch>) -> bool + '_ {
    move |branch| branch.as_ref().and_then(|b| b.name.as_deref()) == Some(name)
}

fn run(f: &Fixture, terminal: u32, output: &Receiver<Vec<u8>>, command: &str, token: &str) {
    f.core.run_terminal_block(terminal, command, token).unwrap();
    let needle = format!("{token};end;");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = String::new();
    while !seen.contains(&needle) {
        let left = deadline.saturating_duration_since(Instant::now());
        match output.recv_timeout(left) {
            Ok(chunk) => seen.push_str(&String::from_utf8_lossy(&chunk)),
            Err(_) => panic!("never saw {needle:?} in {seen:?}"),
        }
    }
}

#[test]
fn a_terminal_in_a_checkout_shows_its_branch_and_upstream() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();

    let branch = wait_branch(&branches, "main", named("main")).unwrap();
    assert_eq!(branch.upstream.as_deref(), Some("origin/main"));
    assert_eq!(branch.default_branch.as_deref(), Some("main"));
    assert_eq!(
        (branch.ahead, branch.behind, branch.behind_default),
        (0, 0, 0)
    );
    assert!(!branch.dirty);
    assert!(!branch.upstream_gone);
    assert_eq!(branch.operation, None);
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn a_branch_switched_outside_the_terminal_shows_without_a_prompt() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    // Another program, not the Terminal's shell, switches branch: only the Git folder changes.
    git(&f.work, &["switch", "-q", "-c", "feat/x"]);

    let branch = wait_branch(&branches, "feat/x", named("feat/x")).unwrap();
    assert_eq!(branch.upstream, None);
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn a_command_that_edits_or_commits_updates_the_branch_at_its_end() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let output = f.core.subscribe_terminal(terminal.id).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    run(&f, terminal.id, &output, "echo two > b.txt", "t1");
    wait_branch(&branches, "a dirty checkout", |b| {
        b.as_ref().is_some_and(|b| b.dirty)
    });

    run(
        &f,
        terminal.id,
        &output,
        "git add . && git -c user.name=T -c user.email=t@example.com commit -qm two",
        "t2",
    );
    let branch = wait_branch(&branches, "one commit ahead", |b| {
        b.as_ref().is_some_and(|b| !b.dirty && b.ahead == 1)
    })
    .unwrap();
    assert_eq!(branch.behind, 0);
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn a_merge_that_stops_on_a_conflict_shows_as_under_way() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    git(&f.work, &["switch", "-q", "-c", "side"]);
    std::fs::write(f.work.join("a.txt"), "side\n").unwrap();
    git(&f.work, &["commit", "-qam", "side"]);
    git(&f.work, &["switch", "-q", "main"]);
    std::fs::write(f.work.join("a.txt"), "main\n").unwrap();
    git(&f.work, &["commit", "-qam", "main"]);
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    // An identity of its own: without one, Git on a CI runner refuses to merge before it starts.
    let merge = Command::new("git")
        .args(["merge", "-q", "side"])
        .current_dir(&f.work)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&merge.stdout).into_owned()
        + &String::from_utf8_lossy(&merge.stderr);
    assert!(
        !merge.status.success() && said.contains("CONFLICT"),
        "the merge conflicts: {said}"
    );

    wait_branch(&branches, "a merge under way", |b| {
        b.as_ref()
            .is_some_and(|b| b.operation == Some(GitOperation::Merge) && b.dirty)
    });
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn a_terminal_outside_every_repository_has_no_branch() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let terminal = f.core.start_block_terminal(None).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();

    assert_eq!(
        branches.recv_timeout(Duration::from_secs(30)).unwrap(),
        None
    );
    assert!(
        branches.recv_timeout(Duration::from_secs(1)).is_err(),
        "nothing changes while the Terminal stays put"
    );
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn the_remote_check_fetches_only_in_an_acted_upon_project_whose_remote_moved() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    // Someone else pushes to `main`.
    let other = f.tmp.path().join("other");
    git(
        f.tmp.path(),
        &[
            "clone",
            "-q",
            f.remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    std::fs::write(other.join("c.txt"), "three\n").unwrap();
    git(&other, &["add", "."]);
    git(&other, &["commit", "-qm", "three"]);
    git(&other, &["push", "-q", "origin", "main"]);

    assert!(
        !f.core.check_terminal_branch_remote(terminal.id).unwrap(),
        "no contact with the remote before the user acts in the Project"
    );

    f.core.mark_project_acted_upon(project.id).unwrap();
    let start = Instant::now();
    assert!(
        f.core
            .check_terminal_branch_remote_at(terminal.id, start)
            .unwrap()
    );
    wait_branch(&branches, "one commit behind", |b| {
        b.as_ref().is_some_and(|b| b.behind == 1)
    });

    // It moves again, but the remote is asked at most once per interval.
    std::fs::write(other.join("d.txt"), "four\n").unwrap();
    git(&other, &["add", "."]);
    git(&other, &["commit", "-qm", "four"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let soon = start + Duration::from_secs(30);
    assert!(
        !f.core
            .check_terminal_branch_remote_at(terminal.id, soon)
            .unwrap()
    );
    let later = start + Duration::from_secs(150);
    assert!(
        f.core
            .check_terminal_branch_remote_at(terminal.id, later)
            .unwrap()
    );
    wait_branch(&branches, "two commits behind", |b| {
        b.as_ref().is_some_and(|b| b.behind == 2)
    });
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn the_remote_check_rejects_an_unknown_terminal() {
    let f = fixture();
    assert!(f.core.check_terminal_branch_remote(9999).is_err());
    assert!(f.core.subscribe_terminal_branch(9999).is_err());
}

#[test]
fn the_branch_list_shows_local_and_remote_branches_with_their_state() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    git(&f.work, &["switch", "-q", "-c", "ahead"]);
    git(&f.work, &["push", "-q", "-u", "origin", "ahead"]);
    std::fs::write(f.work.join("d.txt"), "d\n").unwrap();
    git(&f.work, &["add", "."]);
    git(&f.work, &["commit", "-qm", "d"]);
    git(&f.work, &["push", "-q", "origin", "main:only-remote"]);
    git(&f.work, &["switch", "-q", "main"]);
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    let list = f.core.terminal_branches(terminal.id).unwrap();
    let find = |name: &str| list.iter().find(|b| b.name == name).unwrap().clone();
    assert_eq!((find("ahead").ahead, find("ahead").behind), (1, 0));
    assert!(!find("main").remote_only);
    assert_eq!(find("main").upstream.as_deref(), Some("origin/main"));
    assert!(find("only-remote").remote_only);
    assert!(list.iter().all(|b| b.name != "HEAD"));
    assert_eq!(
        list[0].name, "main",
        "the default branch leads even when not the latest"
    );
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn switching_branch_moves_the_checkout_and_the_chip_follows() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    git(&f.work, &["branch", "local"]);
    git(&f.work, &["push", "-q", "origin", "main:only-remote"]);
    git(&f.work, &["fetch", "-q"]);
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    f.core.switch_terminal_branch(terminal.id, "local").unwrap();
    wait_branch(&branches, "local", named("local"));
    assert!(f.core.project_acted_upon(project.id).unwrap());

    f.core
        .switch_terminal_branch(terminal.id, "only-remote")
        .unwrap();
    let branch = wait_branch(&branches, "only-remote", named("only-remote")).unwrap();
    assert_eq!(branch.upstream.as_deref(), Some("origin/only-remote"));
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn switching_refuses_bad_names_unknown_branches_and_terminals_outside_a_repository() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    for bad in [
        "",
        "-f",
        "--orphan=x",
        "a..b",
        "HEAD@{1}",
        "x y",
        "a:b",
        &"x".repeat(300),
    ] {
        assert!(
            f.core.switch_terminal_branch(terminal.id, bad).is_err(),
            "{bad:?}"
        );
    }
    assert!(
        f.core
            .switch_terminal_branch(terminal.id, "missing")
            .is_err()
    );
    assert!(f.core.switch_terminal_branch(9999, "main").is_err());
    assert!(f.core.terminal_branches(9999).is_err());

    let outside = f.core.start_block_terminal(None).unwrap();
    let none = f.core.subscribe_terminal_branch(outside.id).unwrap();
    assert_eq!(none.recv_timeout(Duration::from_secs(30)).unwrap(), None);
    assert!(f.core.terminal_branches(outside.id).is_err());
    assert!(f.core.switch_terminal_branch(outside.id, "main").is_err());
    f.core.close_terminal(terminal.id).unwrap();
    f.core.close_terminal(outside.id).unwrap();
}

#[test]
fn a_branch_checked_out_in_another_folder_is_marked_and_switching_to_it_says_why_not() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let elsewhere = f.tmp.path().join("elsewhere");
    git(
        &f.work,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "busy",
            elsewhere.to_str().unwrap(),
        ],
    );
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    let list = f.core.terminal_branches(terminal.id).unwrap();
    let busy = list.iter().find(|b| b.name == "busy").unwrap();
    assert_eq!(
        busy.checked_out_at
            .as_deref()
            .map(Path::new)
            .map(|p| p.canonicalize().unwrap()),
        Some(elsewhere.canonicalize().unwrap())
    );
    let main = list.iter().find(|b| b.name == "main").unwrap();
    assert_eq!(main.checked_out_at, None, "checked out here, not elsewhere");

    let error = f
        .core
        .switch_terminal_branch(terminal.id, "busy")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("already checked out in another folder"),
        "{error}"
    );
    assert!(!error.contains("fatal:"), "{error}");
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn uncommitted_changes_count_the_lines_they_add_and_remove() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let output = f.core.subscribe_terminal(terminal.id).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    // One line replaced by two in a tracked file (one staged), three in a new file, and a new
    // binary file that counts no lines.
    std::fs::write(f.work.join("a.txt"), "uno\ndue\n").unwrap();
    std::fs::create_dir_all(f.work.join("new")).unwrap();
    std::fs::write(f.work.join("new/n.txt"), "1\n2\n3").unwrap();
    std::fs::write(f.work.join("new/b.bin"), b"\0\n\n\n").unwrap();
    git(&f.work, &["add", "a.txt"]);
    run(&f, terminal.id, &output, "true", "t1");

    let branch = wait_branch(&branches, "the counted lines", |b| {
        b.as_ref().is_some_and(|b| b.dirty && b.added > 0)
    })
    .unwrap();
    assert_eq!((branch.added, branch.removed), (2 + 3, 1));

    run(
        &f,
        terminal.id,
        &output,
        "git reset -q && git checkout -q -- a.txt && rm -r new",
        "t2",
    );
    let branch = wait_branch(&branches, "a clean checkout", |b| {
        b.as_ref().is_some_and(|b| !b.dirty)
    })
    .unwrap();
    assert_eq!((branch.added, branch.removed), (0, 0));
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn switching_waits_for_the_running_command() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    git(&f.work, &["branch", "other"]);
    let project = f.core.add_project(&f.work.to_string_lossy()).unwrap();
    let terminal = f.core.start_block_terminal(Some(project.id)).unwrap();
    let output = f.core.subscribe_terminal(terminal.id).unwrap();
    let branches = f.core.subscribe_terminal_branch(terminal.id).unwrap();
    wait_branch(&branches, "main", named("main"));

    f.core
        .run_terminal_block(terminal.id, "sleep 2", "t1")
        .unwrap();
    let error = f
        .core
        .switch_terminal_branch(terminal.id, "other")
        .unwrap_err()
        .to_string();
    assert!(error.contains("A command is running"), "{error}");

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = String::new();
    while !seen.contains("t1;end;") {
        let chunk = output
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the block ends");
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    f.core.switch_terminal_branch(terminal.id, "other").unwrap();
    wait_branch(&branches, "other", named("other"));
    f.core.close_terminal(terminal.id).unwrap();
}
