#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; fixtures start their own repositories"
)]
mod support;

use oxide_core::{
    GitDiffHunkKind, GitFileStatus, git_diff_hunks_at, git_file_statuses_at, git_head_content_at,
};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Oxide Test")
        .env("GIT_AUTHOR_EMAIL", "test@oxide.dev")
        .env("GIT_COMMITTER_NAME", "Oxide Test")
        .env("GIT_COMMITTER_EMAIL", "test@oxide.dev")
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn non_git_directory_returns_empty_results() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(git_file_statuses_at(dir.path()).is_empty());
    assert_eq!(git_head_content_at(dir.path(), "a.txt").unwrap(), None);
    assert!(git_diff_hunks_at(dir.path(), "a.txt").unwrap().is_empty());
}

#[test]
fn initial_repo_without_head_handles_untracked_and_staged_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init"]);
    fs::write(dir.path().join("staged.txt"), "hello\nworld\n").unwrap();
    fs::write(dir.path().join("new file.txt"), "alpha\nbeta\n").unwrap();
    git(dir.path(), &["add", "staged.txt"]);

    let statuses = git_file_statuses_at(dir.path());
    assert_eq!(statuses.get("staged.txt"), Some(&GitFileStatus::Added));
    assert_eq!(
        statuses.get("new file.txt"),
        Some(&GitFileStatus::Untracked)
    );

    assert_eq!(git_head_content_at(dir.path(), "staged.txt").unwrap(), None);

    let staged_hunks = git_diff_hunks_at(dir.path(), "staged.txt").unwrap();
    assert_eq!(staged_hunks.len(), 1);
    assert_eq!(staged_hunks[0].kind, GitDiffHunkKind::Added);
    assert_eq!(staged_hunks[0].new_lines, vec!["hello", "world"]);

    let untracked_hunks = git_diff_hunks_at(dir.path(), "new file.txt").unwrap();
    assert_eq!(untracked_hunks.len(), 1);
    assert_eq!(untracked_hunks[0].kind, GitDiffHunkKind::Added);
    assert_eq!(untracked_hunks[0].new_lines, vec!["alpha", "beta"]);
}

#[test]
fn tracks_modified_deleted_added_untracked_ignored_and_spaces() {
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init"]);
    fs::write(dir.path().join(".gitignore"), "ignored.log\nbuild/\n").unwrap();
    fs::write(dir.path().join("notes with spaces.txt"), "1\n2\n3\n4\n5\n").unwrap();
    fs::write(dir.path().join("gone.txt"), "bye\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-m", "initial"]);

    // Modify with added, modified, and deleted hunks
    fs::write(
        dir.path().join("notes with spaces.txt"),
        "1\nTWO\n3\n5\n6\n",
    )
    .unwrap();
    fs::remove_file(dir.path().join("gone.txt")).unwrap();
    fs::write(dir.path().join("added.txt"), "new\n").unwrap();
    git(dir.path(), &["add", "added.txt"]);
    fs::write(dir.path().join("untracked.txt"), "temp\n").unwrap();
    fs::write(dir.path().join("ignored.log"), "noise\n").unwrap();
    fs::create_dir_all(dir.path().join("build")).unwrap();
    fs::write(dir.path().join("build/out.o"), "bin").unwrap();

    let statuses = git_file_statuses_at(dir.path());
    assert_eq!(
        statuses.get("notes with spaces.txt"),
        Some(&GitFileStatus::Modified)
    );
    assert_eq!(statuses.get("gone.txt"), Some(&GitFileStatus::Deleted));
    assert_eq!(statuses.get("added.txt"), Some(&GitFileStatus::Added));
    assert_eq!(
        statuses.get("untracked.txt"),
        Some(&GitFileStatus::Untracked)
    );
    assert_eq!(statuses.get("ignored.log"), Some(&GitFileStatus::Ignored));
    assert_eq!(statuses.get("build"), Some(&GitFileStatus::Ignored));

    let head = git_head_content_at(dir.path(), "notes with spaces.txt")
        .unwrap()
        .expect("HEAD content");
    assert_eq!(head, "1\n2\n3\n4\n5\n");

    let hunks = git_diff_hunks_at(dir.path(), "notes with spaces.txt").unwrap();
    assert_eq!(hunks.len(), 3);
    assert_eq!(hunks[0].kind, GitDiffHunkKind::Modified);
    assert_eq!(hunks[0].old_lines, vec!["2"]);
    assert_eq!(hunks[0].new_lines, vec!["TWO"]);
    assert_eq!(hunks[1].kind, GitDiffHunkKind::Deleted);
    assert_eq!(hunks[1].old_lines, vec!["4"]);
    assert_eq!(hunks[2].kind, GitDiffHunkKind::Added);
    assert_eq!(hunks[2].new_lines, vec!["6"]);
}

#[test]
fn rejects_path_traversal_in_head_and_diff_queries() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(git_head_content_at(dir.path(), "../outside.txt").is_err());
    assert!(git_diff_hunks_at(dir.path(), "../outside.txt").is_err());
}

#[test]
fn ignores_untracked_symlink_escaping_repo_root() {
    if !support::unix_only("symlinks") {
        return;
    }
    let outside = tempfile::tempdir().expect("outside tempdir");
    let secret = outside.path().join("secret.txt");
    fs::write(&secret, "top secret\n").unwrap();

    let repo = tempfile::tempdir().expect("repo tempdir");
    git(repo.path(), &["init"]);
    support::symlink(&secret, &repo.path().join("escape.txt"));

    let hunks = git_diff_hunks_at(repo.path(), "escape.txt").unwrap();
    assert!(hunks.is_empty());
}
