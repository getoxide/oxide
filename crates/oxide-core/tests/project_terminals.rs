//! Oxide is Projects and plain terminals: a terminal is a shell in a folder and a Project can hold
//! several (ADR-0018, ADR-0023).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]
use oxide_core::Core;
use rusqlite::Connection;
use std::path::Path;

fn open_with_project(dir: &Path) -> (Core, u32, std::path::PathBuf) {
    let core = Core::open(dir.join("home")).unwrap();
    let folder = dir.join("my-project");
    std::fs::create_dir_all(folder.join(".git")).unwrap();
    let canonical = folder.canonicalize().unwrap();
    let id = core.add_project(&folder.to_string_lossy()).unwrap().id;
    (core, id, canonical)
}

#[test]
fn a_new_terminal_is_a_shell_in_the_projects_folder() {
    // The shell input below is POSIX, so these tests do not run on Windows.
    if cfg!(windows) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (core, project, folder) = open_with_project(tmp.path());

    let terminal = core.start_block_terminal(Some(project)).unwrap();

    assert_eq!(
        Path::new(&terminal.cwd).canonicalize().unwrap(),
        folder,
        "the shell starts in the Project's folder"
    );
    core.close_terminal(terminal.id).unwrap();
}

#[test]
fn a_project_holds_several_terminals_each_with_its_own_shell() {
    // The shell input below is POSIX, so these tests do not run on Windows.
    if cfg!(windows) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (core, project, _) = open_with_project(tmp.path());

    let first = core.start_block_terminal(Some(project)).unwrap();
    let second = core.start_block_terminal(Some(project)).unwrap();

    assert_ne!(first.id, second.id);
    assert_ne!(first.pid, second.pid, "each terminal runs its own shell");
    core.close_terminal(first.id).unwrap();
    core.write_terminal(second.id, b"true\n")
        .expect("closing one terminal leaves the other running");
    core.close_terminal(second.id).unwrap();
}

#[test]
fn closing_a_terminal_ends_its_shell() {
    // The shell input below is POSIX, so these tests do not run on Windows.
    if cfg!(windows) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (core, project, _) = open_with_project(tmp.path());
    let terminal = core.start_block_terminal(Some(project)).unwrap();

    core.close_terminal(terminal.id).unwrap();

    assert!(core.write_terminal(terminal.id, b"true\n").is_err());
    assert!(core.close_terminal(terminal.id).is_err(), "already closed");
}

#[test]
fn closing_every_terminal_in_the_background_ends_each_shell_and_its_output_stream() {
    // The shell input below is POSIX, so these tests do not run on Windows.
    if cfg!(windows) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (core, project, _) = open_with_project(tmp.path());
    let other_folder = tmp.path().join("other");
    std::fs::create_dir_all(other_folder.join(".git")).unwrap();
    let other = core
        .add_project(&other_folder.to_string_lossy())
        .unwrap()
        .id;
    let first = core.start_block_terminal(Some(project)).unwrap();
    let elsewhere = core.start_block_terminal(Some(other)).unwrap();
    let output = core.subscribe_terminal(first.id).unwrap();

    core.close_all_terminals_in_background();

    assert!(core.write_terminal(first.id, b"true\n").is_err());
    assert!(core.write_terminal(elsewhere.id, b"true\n").is_err());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match output.recv_timeout(left) {
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                panic!("a closed terminal's output stream must end, so its forwarder stops")
            }
        }
    }
    let next = core.start_block_terminal(Some(project)).unwrap();
    core.write_terminal(next.id, b"true\n")
        .expect("a terminal started afterwards runs");
    core.close_terminal(next.id).unwrap();
}

#[test]
fn an_older_database_is_adopted_keeping_projects_and_leaving_folders_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let worktree = tmp.path().join("worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    let db = tmp.path().join("oxide.db");
    let old_version = 40;
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE projects (
                 id INTEGER PRIMARY KEY, name TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
                 created_at TEXT NOT NULL DEFAULT '2026-01-01T00:00:00Z',
                 hidden INTEGER NOT NULL DEFAULT 0, opened_at TEXT,
                 acted_upon INTEGER NOT NULL DEFAULT 0, setup_command TEXT,
                 verification_commands TEXT NOT NULL DEFAULT '[]'
             );
             CREATE TABLE threads (
                 id INTEGER PRIMARY KEY, project_id INTEGER NOT NULL REFERENCES projects(id),
                 worktree_path TEXT, branch TEXT
             );
             CREATE TABLE turns (id INTEGER PRIMARY KEY, thread_id INTEGER NOT NULL REFERENCES threads(id));
             CREATE TABLE app_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO projects (id, name, path, opened_at) VALUES (1, 'p', '/p', '2026-01-01T00:00:00Z');
             INSERT INTO threads (id, project_id, worktree_path, branch) VALUES (7, 1, '{}', 'oxide/feature');
             INSERT INTO turns (id, thread_id) VALUES (1, 7);
             INSERT INTO app_state (key, value) VALUES ('selection', '[1,7]'), ('favourite_models', '[]');
             PRAGMA user_version = {old_version};",
            worktree.display()
        ))
        .unwrap();
    }

    let core = Core::open(tmp.path()).unwrap();

    let projects = core.list_projects().unwrap();
    assert_eq!(projects.len(), 1, "the Project is still known");
    let conn = Connection::open(&db).unwrap();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let fresh = tempfile::tempdir().unwrap();
    drop(Core::open(fresh.path()).unwrap());
    let fresh_tables: Vec<String> = Connection::open(fresh.path().join("oxide.db"))
        .unwrap()
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let (mut tables, mut fresh_tables) = (tables, fresh_tables);
    tables.sort();
    fresh_tables.sort();
    assert_eq!(tables, fresh_tables, "same tables as a fresh install");
    let favourites: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM app_state WHERE key = 'favourite_models'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(favourites, 0, "settings of removed features are dropped");
    assert!(worktree.is_dir(), "a worktree folder is never deleted");
    let backup = tmp.path().join(format!("oxide.db.bak-{old_version}"));
    assert!(backup.exists(), "the old data was backed up first");
    let backed_up: i64 = Connection::open(&backup)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM turns", [], |r| r.get(0))
        .unwrap();
    assert_eq!(backed_up, 1, "the backup still holds the old data");
}

#[test]
fn terminal_settings_default_and_persist_across_restarts() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let core = Core::open(&home).unwrap();

    let defaults = core.terminal_settings().unwrap();
    assert_eq!(defaults.shell, oxide_core::ShellKind::Default);
    assert!(defaults.load_user_config);

    let os_shell = if cfg!(windows) {
        oxide_core::ShellKind::PowerShell
    } else {
        oxide_core::ShellKind::Bash
    };
    let updated = core
        .set_terminal_settings(oxide_core::TerminalSettings {
            shell: os_shell,
            load_user_config: false,
            ssh_upload_max_mb: 64,
        })
        .unwrap();
    assert_eq!(updated.shell, os_shell);
    assert!(!updated.load_user_config);
    assert_eq!(updated.ssh_upload_max_mb, 64);
    drop(core);

    let reopened = Core::open(&home).unwrap();
    let persisted = reopened.terminal_settings().unwrap();
    assert_eq!(persisted, updated);
}

#[test]
fn set_terminal_settings_rejects_unsupported_shell_for_os() {
    let tmp = tempfile::tempdir().unwrap();
    let core = Core::open(tmp.path().join("home")).unwrap();

    let invalid = if cfg!(windows) {
        vec![oxide_core::ShellKind::Zsh, oxide_core::ShellKind::Bash]
    } else {
        vec![
            oxide_core::ShellKind::PowerShell,
            oxide_core::ShellKind::Pwsh,
        ]
    };
    for shell in invalid {
        let err = core.set_terminal_settings(oxide_core::TerminalSettings {
            shell,
            load_user_config: true,
            ..Default::default()
        });
        assert!(err.is_err(), "expected {shell:?} to be rejected on this OS");
    }
    assert_eq!(
        core.terminal_settings().unwrap(),
        oxide_core::TerminalSettings::default()
    );
}

#[test]
fn available_shells_includes_default_and_os_shells() {
    let tmp = tempfile::tempdir().unwrap();
    let core = Core::open(tmp.path().join("home")).unwrap();
    let shells = core.available_shells();
    assert!(
        shells
            .iter()
            .any(|s| s.kind == oxide_core::ShellKind::Default && s.is_default)
    );
    if cfg!(windows) {
        assert!(
            shells
                .iter()
                .any(|s| s.kind == oxide_core::ShellKind::PowerShell)
        );
    } else {
        assert!(shells.iter().any(|s| matches!(
            s.kind,
            oxide_core::ShellKind::Zsh | oxide_core::ShellKind::Bash
        )));
    }
}

#[test]
fn updated_terminal_settings_apply_to_new_terminals_without_disrupting_running_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, project, _) = open_with_project(tmp.path());

    let first = core.start_block_terminal(Some(project)).unwrap();
    let os_shell = if cfg!(windows) {
        oxide_core::ShellKind::PowerShell
    } else {
        oxide_core::ShellKind::Bash
    };
    core.set_terminal_settings(oxide_core::TerminalSettings {
        shell: os_shell,
        load_user_config: false,
        ..Default::default()
    })
    .unwrap();
    let second = core.start_block_terminal(Some(project)).unwrap();

    assert_ne!(first.id, second.id);
    core.write_terminal(first.id, b"echo ok\r\n").unwrap();
    core.write_terminal(second.id, b"echo ok\r\n").unwrap();
    core.close_terminal(first.id).unwrap();
    core.close_terminal(second.id).unwrap();
}

#[test]
fn interrupting_a_terminal_force_stops_the_foreground_command_and_keeps_the_shell_alive() {
    if cfg!(windows) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (core, project, _) = open_with_project(tmp.path());
    core.set_terminal_settings(oxide_core::TerminalSettings {
        shell: oxide_core::ShellKind::Bash,
        load_user_config: false,
        ..Default::default()
    })
    .unwrap();
    let terminal = core.start_block_terminal(Some(project)).unwrap();
    let rx = core.subscribe_terminal(terminal.id).unwrap();

    let mut seen = String::new();
    let read_until =
        |rx: &crossbeam_channel::Receiver<Vec<u8>>, seen: &mut String, needle: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !seen.contains(needle) {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for {needle:?} in {seen:?}"
                );
                let chunk = rx.recv_timeout(remaining).unwrap();
                seen.push_str(&String::from_utf8_lossy(&chunk));
            }
        };

    read_until(&rx, &mut seen, "\x1b]633;Oxide;prompt;");

    core.run_terminal_block(terminal.id, "trap '' INT TERM; sleep 60", "tok1")
        .unwrap();
    read_until(&rx, &mut seen, "\x1b]633;Oxide;tok1;start\x07");
    std::thread::sleep(std::time::Duration::from_millis(150));

    core.interrupt_terminal(terminal.id).unwrap();
    read_until(&rx, &mut seen, "\x1b]633;Oxide;tok1;end;");

    core.run_terminal_block(terminal.id, "echo still-alive", "tok2")
        .unwrap();
    read_until(&rx, &mut seen, "\x1b]633;Oxide;tok2;end;0;");
    assert!(seen.contains("still-alive"), "{seen:?}");

    core.close_terminal(terminal.id).unwrap();
}

/// The version that kept Terminals per Project remembered the selected Project in Core; the one-time
/// conversion of its saved session reads it once to keep that Project's Terminal selected.
#[test]
fn the_previous_versions_selected_project_is_read_back_once_known() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let core = Core::open(&home).unwrap();
    assert_eq!(
        core.previous_selection().unwrap(),
        None,
        "nothing remembered"
    );
    let mut ids = Vec::new();
    for name in ["first", "second"] {
        let folder = tmp.path().join(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        ids.push(core.add_project(&folder.to_string_lossy()).unwrap().id);
    }
    drop(core);
    let remember = |value: &str| {
        Connection::open(home.join("oxide.db"))
            .unwrap()
            .execute(
                "INSERT INTO app_state (key, value) VALUES ('selection', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [value],
            )
            .unwrap();
    };

    remember(&format!("[{}, null]", ids[1]));
    assert_eq!(
        Core::open(&home).unwrap().previous_selection().unwrap(),
        Some(ids[1])
    );

    remember("[999, null]");
    assert_eq!(
        Core::open(&home).unwrap().previous_selection().unwrap(),
        None,
        "a Project that is gone"
    );
    remember("not json");
    assert_eq!(
        Core::open(&home).unwrap().previous_selection().unwrap(),
        None,
        "a value Oxide never wrote"
    );
}

#[test]
fn bash_block_terminal_keeps_pty_echo_enabled_for_commands() {
    if cfg!(windows) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let core = Core::open(tmp.path()).unwrap();
    core.set_terminal_settings(oxide_core::TerminalSettings {
        shell: oxide_platform::ShellKind::Bash,
        load_user_config: false,
        ..Default::default()
    })
    .unwrap();
    let terminal = core.start_block_terminal(None).unwrap();
    let rx = core.subscribe_terminal(terminal.id).unwrap();

    let mut seen = String::new();
    let read_until =
        |rx: &crossbeam_channel::Receiver<Vec<u8>>, seen: &mut String, needle: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !seen.contains(needle) {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for {needle:?} in {seen:?}"
                );
                let chunk = rx.recv_timeout(remaining).unwrap();
                seen.push_str(&String::from_utf8_lossy(&chunk));
            }
        };

    read_until(&rx, &mut seen, "\x1b]633;Oxide;prompt;");
    core.run_terminal_block(terminal.id, "stty -a", "echo-check")
        .unwrap();
    read_until(&rx, &mut seen, "\x1b]633;Oxide;echo-check;end;0;");

    let start = seen.find("\x1b]633;Oxide;echo-check;start\x07").unwrap();
    let block_output = &seen[start..];
    assert!(
        !block_output.contains(" -echo "),
        "bash block terminal left PTY echo disabled (-echo), which breaks ssh remote echo: {block_output:?}"
    );
    core.close_terminal(terminal.id).unwrap();
}

#[test]
fn terminal_settings_validates_and_defaults_ssh_upload_max_mb() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let core = Core::open(&home).unwrap();

    let defaults = core.terminal_settings().unwrap();
    assert_eq!(defaults.ssh_upload_max_mb, 25);

    for invalid in [0, 513, u32::MAX] {
        let err = core.set_terminal_settings(oxide_core::TerminalSettings {
            ssh_upload_max_mb: invalid,
            ..defaults
        });
        assert!(err.is_err(), "expected {invalid} MiB to be rejected");
    }
    assert_eq!(core.terminal_settings().unwrap().ssh_upload_max_mb, 25);

    for boundary in [1, 512] {
        let saved = core
            .set_terminal_settings(oxide_core::TerminalSettings {
                ssh_upload_max_mb: boundary,
                ..defaults
            })
            .unwrap();
        assert_eq!(saved.ssh_upload_max_mb, boundary);
    }
}
