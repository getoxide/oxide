#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

#[path = "../fixtures/gh/install.rs"]
mod fake_gh;
mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oxide_core::{
    Core, GithubAvailability, GithubTarget, LockExt as _, SecretError, SshAuthMode,
    SshConnectOptions, SshConnectOutcome, SshHostDraft, SshHostTarget, SshTrustedHostKey, System,
    TerminalBranch,
};
use support::ssh_server::{ExecStatusResponse, TestSshServer, TestSshServerConfig};
use tempfile::tempdir;

#[derive(Default)]
struct MemorySecretsSystem {
    secrets: Mutex<HashMap<(String, String), String>>,
}

impl System for MemorySecretsSystem {
    fn open_url(&self, _url: &str) {}
    fn open_path(&self, _path: &std::path::Path) {}
    fn reveal_in_finder(&self, _path: &std::path::Path) {}
    fn store_secret(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError> {
        self.secrets
            .lock_recover()
            .insert((service.to_owned(), account.to_owned()), value.to_owned());
        Ok(())
    }
    fn load_secret(&self, service: &str, account: &str) -> Result<Option<String>, SecretError> {
        Ok(self
            .secrets
            .lock_recover()
            .get(&(service.to_owned(), account.to_owned()))
            .cloned())
    }
    fn delete_secret(&self, service: &str, account: &str) -> Result<(), SecretError> {
        self.secrets
            .lock_recover()
            .remove(&(service.to_owned(), account.to_owned()));
        Ok(())
    }
}

fn connect_test_host(core: &Core, port: u16, alias: &str) -> String {
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: alias.to_owned(),
            address: "127.0.0.1".to_owned(),
            user: "alice".to_owned(),
            port: port.to_string(),
            auth_mode: SshAuthMode::Password,
            password: "pw".to_owned(),
            ..Default::default()
        },
    )
    .unwrap();

    let target = SshHostTarget::Oxide(alias.to_owned());
    let SshConnectOutcome::HostKeyUnknown {
        host,
        port,
        algorithm,
        key_base64,
        ..
    } = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap()
    else {
        panic!("expected HostKeyUnknown");
    };
    let SshConnectOutcome::Connected(info) = core
        .connect_ssh_host(
            &target,
            SshConnectOptions {
                trust_host_key: Some(SshTrustedHostKey {
                    host,
                    port,
                    algorithm,
                    key_base64,
                }),
                ..Default::default()
            },
        )
        .unwrap()
    else {
        panic!("expected Connected");
    };
    info.connection_key
}

fn wait_for_branch(
    rx: &crossbeam_channel::Receiver<Option<TerminalBranch>>,
    pred: impl Fn(Option<&TerminalBranch>) -> bool,
) -> Option<TerminalBranch> {
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < deadline {
        if let Ok(branch) = rx.recv_timeout(Duration::from_millis(50))
            && pred(branch.as_ref())
        {
            return branch;
        }
    }
    panic!("timed out waiting for expected remote branch update");
}

#[test]
fn ssh_terminal_tracks_remote_git_branch_and_clears_outside_git() {
    let server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_exec_responder(|cmd| {
                if !cmd.contains("'/home/alice/repo'") {
                    return Vec::new();
                }
                if cmd.contains("rev-parse --show-toplevel") {
                    return b"/home/alice/repo\n/home/alice/repo/.git\n/home/alice/repo/.git\n"
                        .to_vec();
                }
                if cmd.contains("status --porcelain=v2 -z --branch") {
                    return b"# branch.oid abc1234567890\0# branch.head feat/ssh\0# branch.upstream origin/feat/ssh\0# branch.ab +2 -1\x001 .M N... 100644 100644 100644 abc def src/main.rs\0".to_vec();
                }
                if cmd.contains("for-each-ref") && cmd.contains("refs/remotes/origin/HEAD") {
                    return b"refs/remotes/origin/HEAD\trefs/remotes/origin/main\n".to_vec();
                }
                if cmd.contains("rev-list --count") && cmd.contains("HEAD..refs/remotes/origin/main")
                {
                    return b"3\n".to_vec();
                }
                if cmd.contains("diff --numstat") {
                    return b"5\t2\tsrc/main.rs\n".to_vec();
                }
                Vec::new()
            }),
    );

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    let key = connect_test_host(&core, server.port(), "box-git");
    let term = core.open_ssh_terminal_in_cwd(&key, 80, 24, None).unwrap();
    let branch_rx = core.subscribe_terminal_branch(term.id).unwrap();

    core.write_terminal(term.id, b"\x1b]633;Oxide;prompt;/home/alice/repo\x07")
        .unwrap();

    let branch = wait_for_branch(&branch_rx, |b| {
        b.is_some_and(|b| b.name.as_deref() == Some("feat/ssh"))
    })
    .unwrap();
    assert_eq!(branch.commit.as_deref(), Some("abc1234"));
    assert_eq!(branch.upstream.as_deref(), Some("origin/feat/ssh"));
    assert_eq!(branch.ahead, 2);
    assert_eq!(branch.behind, 1);
    assert_eq!(branch.behind_default, 3);
    assert_eq!(branch.default_branch.as_deref(), Some("main"));
    assert!(branch.dirty);
    assert_eq!(branch.added, 5);
    assert_eq!(branch.removed, 2);

    core.write_terminal(term.id, b"\x1b]633;Oxide;prompt;/tmp/outside\x07")
        .unwrap();
    let cleared = wait_for_branch(&branch_rx, |b| b.is_none());
    assert_eq!(cleared, None);

    core.close_terminal(term.id).unwrap();
    core.disconnect_ssh_host(&key).unwrap();
}
#[test]
fn ssh_terminal_resolves_github_owner_repo_and_handles_unlinked() {
    let remote_url = Arc::new(Mutex::new(
        "https://github.com/getoxide/oxide.git".to_string(),
    ));
    let remote_url_for_server = Arc::clone(&remote_url);

    let server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_exec_status_responder(move |cmd| {
                if !cmd.contains("'/home/alice/repo'") {
                    return ExecStatusResponse {
                        exit_status: 128,
                        ..Default::default()
                    };
                }
                if cmd.contains("remote get-url origin") {
                    let url = remote_url_for_server.lock_recover().clone();
                    return ExecStatusResponse {
                        stdout: format!("{url}\n").into_bytes(),
                        ..Default::default()
                    };
                }
                ExecStatusResponse {
                    exit_status: 1,
                    ..Default::default()
                }
            }),
    );

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    let key = connect_test_host(&core, server.port(), "box-gh");
    let term = core.open_ssh_terminal_in_cwd(&key, 80, 24, None).unwrap();

    core.write_terminal(term.id, b"\x1b]633;Oxide;prompt;/home/alice/repo\x07")
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if core.terminal_place(term.id).unwrap().folder == "/home/alice/repo" {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(
        core.terminal_github_repo(term.id).unwrap().as_deref(),
        Some("getoxide/oxide")
    );

    *remote_url.lock_recover() = "git@github.com:octocat/hello-world.git".to_string();
    assert_eq!(
        core.terminal_github_repo(term.id).unwrap().as_deref(),
        Some("octocat/hello-world")
    );

    *remote_url.lock_recover() = "https://user:secret@github.com/org/private-repo".to_string();
    assert_eq!(
        core.terminal_github_repo(term.id).unwrap().as_deref(),
        Some("org/private-repo")
    );

    // Non-GitHub remote returns None.
    *remote_url.lock_recover() = "https://gitlab.com/org/repo.git".to_string();
    assert_eq!(core.terminal_github_repo(term.id).unwrap(), None);

    // Folder outside Git returns None.
    core.write_terminal(term.id, b"\x1b]633;Oxide;prompt;/tmp/plain\x07")
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if core.terminal_place(term.id).unwrap().folder == "/tmp/plain" {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(core.terminal_github_repo(term.id).unwrap(), None);

    core.close_terminal(term.id).unwrap();
    core.disconnect_ssh_host(&key).unwrap();
}
#[test]
fn ssh_terminal_loads_issues_and_prs_via_remote_repo_target() {
    let tmp = tempdir().unwrap();
    let gh_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&gh_dir).unwrap();
    let state = serde_json::json!({
        "auth": "ok",
        "issues": [
            {
                "number": 42,
                "title": "Remote SSH issue",
                "url": "https://github.com/getoxide/oxide/issues/42",
                "state": "OPEN",
                "author": { "login": "octocat" },
                "labels": [],
                "assignees": [],
                "createdAt": "2026-01-01T00:00:00Z",
                "comments": []
            }
        ],
        "prs": {
            "99": {
                "number": 99,
                "title": "Remote SSH PR",
                "url": "https://github.com/getoxide/oxide/pull/99",
                "state": "OPEN",
                "isDraft": false,
                "baseRefName": "main",
                "headRefName": "feat/ssh",
                "isCrossRepository": false,
                "author": { "login": "octocat" },
                "createdAt": "2026-01-01T00:00:00Z",
                "mergedAt": null
            }
        }
    });
    fake_gh::install(&gh_dir, &state);

    let home = tmp.path().join("oxide");
    let user_home = tmp.path().join("user");
    std::fs::create_dir_all(&user_home).unwrap();
    let core = Core::open_with_user_home(&home, &user_home).unwrap();
    core.set_gh_search_path(Some(vec![gh_dir]));

    let target = GithubTarget::RemoteRepo("getoxide/oxide".to_string());
    let st = core.issues_state_for_target(&target).unwrap();
    assert_eq!(st.availability, GithubAvailability::Ready);

    let issues = core
        .list_issues_for_target(&target, false, false, "")
        .unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].number, 42);
    assert_eq!(issues[0].title, "Remote SSH issue");

    let prs = core
        .list_pull_requests_for_target(&target, oxide_core::PullRequestFilter::All, "")
        .unwrap();
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0].number, 99);
    assert_eq!(prs[0].title, "Remote SSH PR");
}

#[test]
fn rejects_invalid_remote_github_repo_slug_before_gh_invocation() {
    let tmp = tempdir().unwrap();
    let home = tmp.path().join("oxide");
    let user_home = tmp.path().join("user");
    let empty_gh_dir = tmp.path().join("empty-gh");
    std::fs::create_dir_all(&user_home).unwrap();
    std::fs::create_dir_all(&empty_gh_dir).unwrap();

    let core = Core::open_with_user_home(&home, &user_home).unwrap();
    // Point gh search path at an empty directory: if gh were invoked it would fail with "not found",
    // not with "Invalid GitHub repository".
    core.set_gh_search_path(Some(vec![empty_gh_dir]));

    for bad_slug in [
        "-bad/repo",
        "owner/repo/extra",
        "../evil/repo",
        "owner/..evil",
        "owner/repo;rm",
        "owner/repo space",
        "",
        "noslash",
        "owner/",
        "/repo",
    ] {
        let target = GithubTarget::RemoteRepo(bad_slug.to_string());
        let err = core
            .list_issues_for_target(&target, false, false, "")
            .unwrap_err();
        assert!(
            err.to_string().contains("Invalid GitHub repository"),
            "slug {bad_slug:?} should be rejected before gh invocation, got: {err}"
        );
    }
}

#[test]
fn ssh_terminal_lists_and_switches_remote_branches_and_refreshes_on_block_end() {
    let current_branch = Arc::new(Mutex::new("main".to_string()));
    let current_for_server = Arc::clone(&current_branch);

    let server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_exec_status_responder(move |cmd| {
                if !cmd.contains("'/home/alice/repo'") {
                    return ExecStatusResponse {
                        exit_status: 128,
                        ..Default::default()
                    };
                }
                if cmd.contains("rev-parse --show-toplevel") {
                    return ExecStatusResponse {
                        stdout: b"/home/alice/repo\n/home/alice/repo/.git\n/home/alice/repo/.git\n"
                            .to_vec(),
                        ..Default::default()
                    };
                }
                if cmd.contains("status --porcelain=v2 -z --branch") {
                    let cur = current_for_server.lock_recover().clone();
                    return ExecStatusResponse {
                        stdout: format!("# branch.oid abc1234\0# branch.head {cur}\0").into_bytes(),
                        ..Default::default()
                    };
                }
                if cmd.contains("refs/heads/") && cmd.contains("for-each-ref") {
                    let cur = current_for_server.lock_recover().clone();
                    let main_head = if cur == "main" { "*" } else { " " };
                    let feat_head = if cur == "feat/x" { "*" } else { " " };
                    let out = format!(
                        "main\torigin/main\t\t/home/alice/repo\t{main_head}\t100\n\
                         feat/x\t\t\t\t{feat_head}\t200\n"
                    );
                    return ExecStatusResponse {
                        stdout: out.into_bytes(),
                        ..Default::default()
                    };
                }
                if cmd.contains("refs/remotes/origin/") && cmd.contains("for-each-ref") {
                    return ExecStatusResponse {
                        stdout: b"main\t100\nremote-only\t300\n".to_vec(),
                        ..Default::default()
                    };
                }
                if cmd.contains("show-ref --verify --quiet 'refs/heads/feat/x'")
                    || cmd.contains("show-ref --verify --quiet 'refs/heads/main'")
                {
                    return ExecStatusResponse {
                        stdout: b"yes\n".to_vec(),
                        ..Default::default()
                    };
                }
                if cmd.contains("switch 'feat/x'") {
                    *current_for_server.lock_recover() = "feat/x".to_string();
                    return ExecStatusResponse::default();
                }
                if cmd.contains("switch 'main'") {
                    *current_for_server.lock_recover() = "main".to_string();
                    return ExecStatusResponse::default();
                }
                ExecStatusResponse::default()
            }),
    );

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    let key = connect_test_host(&core, server.port(), "box-switch");
    let term = core.open_ssh_terminal_in_cwd(&key, 80, 24, None).unwrap();
    let branch_rx = core.subscribe_terminal_branch(term.id).unwrap();

    core.write_terminal(term.id, b"\x1b]633;Oxide;prompt;/home/alice/repo\x07")
        .unwrap();
    let initial = wait_for_branch(&branch_rx, |b| {
        b.is_some_and(|b| b.name.as_deref() == Some("main"))
    })
    .unwrap();
    assert_eq!(initial.name.as_deref(), Some("main"));

    let choices = core.terminal_branches(term.id).unwrap();
    let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["main", "remote-only", "feat/x"]);
    assert!(choices[1].remote_only);

    // Switching while a Command block is running is refused.
    core.run_terminal_block(term.id, "sleep 1", "blk-run")
        .unwrap();
    let err = core.switch_terminal_branch(term.id, "feat/x").unwrap_err();
    assert!(err.to_string().contains("running"));

    // End the block (simulating a command that changed branch on disk) and verify refresh.
    *current_branch.lock_recover() = "feat/x".to_string();
    core.write_terminal(
        term.id,
        b"\x1b]633;Oxide;blk-run;end;0;/home/alice/repo\x07",
    )
    .unwrap();
    let updated = wait_for_branch(&branch_rx, |b| {
        b.is_some_and(|b| b.name.as_deref() == Some("feat/x"))
    })
    .unwrap();
    assert_eq!(updated.name.as_deref(), Some("feat/x"));

    // Explicit switch_terminal_branch back to main also works.
    core.switch_terminal_branch(term.id, "main").unwrap();
    let switched = wait_for_branch(&branch_rx, |b| {
        b.is_some_and(|b| b.name.as_deref() == Some("main"))
    })
    .unwrap();
    assert_eq!(switched.name.as_deref(), Some("main"));

    core.close_terminal(term.id).unwrap();
    core.disconnect_ssh_host(&key).unwrap();
}

#[test]
fn ssh_terminal_switch_error_explains_reason_and_redacts_credentials() {
    let server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_exec_status_responder(|cmd| {
                if !cmd.contains("'/home/alice/repo'") {
                    return ExecStatusResponse {
                        exit_status: 128,
                        ..Default::default()
                    };
                }
                if cmd.contains("rev-parse --show-toplevel") {
                    return ExecStatusResponse {
                        stdout: b"/home/alice/repo\n/home/alice/repo/.git\n/home/alice/repo/.git\n"
                            .to_vec(),
                        ..Default::default()
                    };
                }
                if cmd.contains("status --porcelain=v2 -z --branch") {
                    return ExecStatusResponse {
                        stdout: b"# branch.oid abc1234\0# branch.head main\0".to_vec(),
                        ..Default::default()
                    };
                }
                if cmd.contains("show-ref --verify --quiet 'refs/heads/feat/fail'") {
                    return ExecStatusResponse {
                        stdout: b"yes\n".to_vec(),
                        ..Default::default()
                    };
                }
                if cmd.contains("switch 'feat/fail'") {
                    return ExecStatusResponse {
                        stderr: b"error: https://alice:super-secret@github.com/org/repo.git would be overwritten by checkout\n".to_vec(),
                        exit_status: 1,
                        ..Default::default()
                    };
                }
                ExecStatusResponse::default()
            }),
    );

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    let key = connect_test_host(&core, server.port(), "box-err");
    let term = core.open_ssh_terminal_in_cwd(&key, 80, 24, None).unwrap();
    let branch_rx = core.subscribe_terminal_branch(term.id).unwrap();

    core.write_terminal(term.id, b"\x1b]633;Oxide;prompt;/home/alice/repo\x07")
        .unwrap();
    wait_for_branch(&branch_rx, |b| {
        b.is_some_and(|b| b.name.as_deref() == Some("main"))
    });

    let err = core
        .switch_terminal_branch(term.id, "feat/fail")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("uncommitted changes would be overwritten"),
        "expected explained switch error, got: {err}"
    );
    assert!(
        !err.contains("super-secret"),
        "expected credentials to be redacted, got: {err}"
    );

    core.close_terminal(term.id).unwrap();
    core.disconnect_ssh_host(&key).unwrap();
}
