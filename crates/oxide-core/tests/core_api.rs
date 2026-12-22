#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; fixtures start their own repositories and share state through plain mutexes"
)]
mod support;

use oxide_core::Core;
use rusqlite::Connection;

fn user_version(path: &std::path::Path) -> u32 {
    Connection::open(path)
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

#[test]
fn creates_home_and_lists_no_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join(".oxide");

    let core = Core::open(&home).unwrap();

    assert!(home.join("oxide.db").exists());
    assert_eq!(core.list_projects().unwrap(), vec![]);
}

#[test]
fn database_uses_wal() {
    let tmp = tempfile::tempdir().unwrap();
    let core = Core::open(tmp.path()).unwrap();
    drop(core);
    let mode: String = Connection::open(tmp.path().join("oxide.db"))
        .unwrap()
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn fresh_database_migrates_to_latest_without_backup() {
    let tmp = tempfile::tempdir().unwrap();
    Core::open(tmp.path()).unwrap();

    assert_eq!(
        user_version(&tmp.path().join("oxide.db")),
        oxide_core::MIGRATIONS.len() as u32
    );
    assert!(!tmp.path().join("oxide.db.bak-0").exists());
}

#[test]
fn migration_bumps_user_version_after_backing_up_previous_version() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("oxide.db");
    let v1 = "CREATE TABLE a (x INTEGER); INSERT INTO a VALUES (7);";
    let v2 = "CREATE TABLE b (y INTEGER);";

    drop(Core::open_with_migrations(tmp.path(), &[v1]).unwrap());
    assert_eq!(user_version(&db), 1);
    assert!(!tmp.path().join("oxide.db.bak-1").exists());

    drop(Core::open_with_migrations(tmp.path(), &[v1, v2]).unwrap());
    assert_eq!(user_version(&db), 2);

    let backup = tmp.path().join("oxide.db.bak-1");
    assert_eq!(user_version(&backup), 1);
    let rows: i64 = Connection::open(&backup)
        .unwrap()
        .query_row("SELECT x FROM a", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 7);
}

#[test]
fn refuses_a_database_from_a_newer_build() {
    let tmp = tempfile::tempdir().unwrap();
    drop(Core::open_with_migrations(tmp.path(), &["SELECT 1;", "SELECT 2;"]).unwrap());

    let err = Core::open_with_migrations(tmp.path(), &["SELECT 1;"])
        .err()
        .unwrap();
    assert!(matches!(
        err,
        oxide_core::Error::DatabaseTooNew {
            found: 2,
            supported: 1
        }
    ));
}

#[test]
fn terminal_session_accepts_input_streams_output_and_shuts_down_its_process_group() {
    use std::time::Duration;
    if !support::unix_only("POSIX job control and process groups") {
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let core = Core::open(tmp.path().join("oxide")).unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let project_id = {
        let conn = Connection::open(tmp.path().join("oxide/oxide.db")).unwrap();
        conn.execute(
            "INSERT INTO projects (name, path) VALUES ('project', ?1)",
            [root.to_string_lossy().as_ref()],
        )
        .unwrap();
        conn.last_insert_rowid() as u32
    };
    let terminal = core.start_block_terminal(Some(project_id)).unwrap();
    assert_eq!(terminal.cwd, root.to_string_lossy());
    let rx = core.subscribe_terminal(terminal.id).unwrap();
    let pid = terminal.pid;
    // Typed input is only safe once the shell reads it: a shell still starting on a busy machine
    // can lose what was typed before its first prompt.
    let mut output = String::new();
    receive_until(&rx, &mut output, "\x1b]633;Oxide;prompt;");

    core.write_terminal(
        terminal.id,
        // `jobs -p`, not `$!`: macOS bash 3.2 runs history expansion on typed input and
        // reports "event not found" for the `!`. zsh prints the job's whole line, so only the
        // pid is kept (the job number and `sleep 60` have fewer digits).
        b"sleep 60 & echo CHILD=$(jobs -p | grep -oE '[0-9]{3,}' | head -n 1); echo READY$((6*7))\n",
    )
    .unwrap();
    receive_until(&rx, &mut output, "READY42");
    let child_pid = output
        .lines()
        // A line editor echoes the typed command too; only the printed line has a number.
        .find_map(|line| line.trim().strip_prefix("CHILD=")?.parse::<i32>().ok())
        .unwrap_or_else(|| panic!("background child pid in {output:?}"));
    core.write_terminal(terminal.id, b"read value; echo received:$value\n")
        .unwrap();
    core.write_terminal(terminal.id, b"hello\n").unwrap();
    receive_until(&rx, &mut output, "received:hello");

    core.close_terminal(terminal.id).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !oxide_platform::process::group_alive(pid as i32)
            && !oxide_platform::process::process_alive(child_pid)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "terminal process group {pid} survived shutdown"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Adds the terminal's output to `output` until it holds `needle`, for up to 30 s: a shell on a
/// busy machine (the whole suite running) can take seconds to start or answer.
fn receive_until(rx: &crossbeam_channel::Receiver<Vec<u8>>, output: &mut String, needle: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !output.contains(needle) {
        let chunk = rx
            .recv_deadline(deadline)
            .unwrap_or_else(|error| panic!("waiting for {needle:?}: {error}; received {output:?}"));
        output.push_str(&String::from_utf8_lossy(&chunk));
    }
}

#[test]
fn lists_projects_most_recent_first() {
    let tmp = tempfile::tempdir().unwrap();
    drop(Core::open(tmp.path()).unwrap());
    let conn = Connection::open(tmp.path().join("oxide.db")).unwrap();
    conn.execute_batch(
        "INSERT INTO projects (name, path) VALUES ('first', '/a'), ('second', '/b');",
    )
    .unwrap();
    drop(conn);

    let names: Vec<_> = Core::open(tmp.path())
        .unwrap()
        .list_projects()
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();

    assert_eq!(names, ["second", "first"]);
}

mod discovery {
    use crate::support::symlink;
    use std::fs;
    use std::path::{Path, PathBuf};

    use oxide_core::{Core, ProjectSummary};

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        core: Core,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("dev").canonicalize_or_create();
        let core = Core::open_with_user_home(tmp.path().join("home"), tmp.path()).unwrap();
        Fixture {
            _tmp: tmp,
            root,
            core,
        }
    }

    trait CanonicalizeOrCreate {
        fn canonicalize_or_create(self) -> PathBuf;
    }
    impl CanonicalizeOrCreate for PathBuf {
        fn canonicalize_or_create(self) -> PathBuf {
            fs::create_dir_all(&self).unwrap();
            self.canonicalize().unwrap()
        }
    }

    fn repo(path: &Path) {
        fs::create_dir_all(path.join(".git")).unwrap();
    }

    fn names(projects: &[ProjectSummary]) -> Vec<&str> {
        let mut n: Vec<_> = projects.iter().map(|p| p.name.as_str()).collect();
        n.sort();
        n
    }

    #[test]
    fn finds_repositories_within_the_depth_limit() {
        let f = fixture();
        repo(&f.root.join("a"));
        repo(&f.root.join("group/b"));
        repo(&f.root.join("l1/l2/l3/deep"));
        repo(&f.root.join("l1/l2/l3/l4/l5/too-deep"));
        fs::create_dir_all(f.root.join("plain")).unwrap();

        let found = f.core.rescan_projects().unwrap();

        assert_eq!(names(&found), ["a", "b", "deep"]);
        assert_eq!(names(&f.core.list_projects().unwrap()), ["a", "b", "deep"]);
        assert!(found.iter().all(|p| !p.hidden && !p.missing));
    }

    #[test]
    fn finds_repositories_inside_the_folders_of_another_repository() {
        let f = fixture();
        let outer = f.root.join("outer");
        let inner = outer.join("client/inner");
        repo(&outer);
        repo(&inner);
        // The skipped folders and the depth limit hold below a repository too.
        repo(&outer.join("node_modules/dependency"));
        repo(&outer.join("l2/l3/l4/l5/too-deep"));

        let found = f.core.rescan_projects().unwrap();

        assert_eq!(names(&found), ["inner", "outer"]);
    }

    #[test]
    fn a_symlink_inside_a_repository_does_not_lead_the_scan_out_of_it() {
        if !crate::support::unix_only("symlinks") {
            return;
        }
        let f = fixture();
        let elsewhere = tempfile::tempdir().unwrap();
        repo(&elsewhere.path().join("outside"));
        let cloned = f.root.join("cloned");
        repo(&cloned);
        fs::create_dir_all(cloned.join("docs")).unwrap();
        symlink(elsewhere.path(), &cloned.join("link"));
        symlink(elsewhere.path(), &cloned.join("docs/link"));

        assert_eq!(names(&f.core.rescan_projects().unwrap()), ["cloned"]);
    }

    #[test]
    fn the_shortest_and_freest_route_to_a_folder_decides_what_is_found_below_it() {
        if !crate::support::unix_only("symlinks") {
            return;
        }
        // The walk is parallel: repeat it, so either route gets to come first.
        for _ in 0..20 {
            let f = fixture();
            let elsewhere = tempfile::tempdir().unwrap();
            let outer = f.root.join("outer");
            repo(&outer);
            // Past the depth limit from the root, within it from `near`.
            repo(&outer.join("l2/l3/l4/l5/deep"));
            symlink(&outer.join("l2/l3/l4"), &f.root.join("near"));
            // Behind a symlink that only the route outside the repository follows.
            repo(&elsewhere.path().join("linked"));
            fs::create_dir_all(outer.join("links")).unwrap();
            symlink(
                &elsewhere.path().join("linked"),
                &outer.join("links/linked"),
            );
            symlink(&outer.join("links"), &f.root.join("links"));

            let found = f.core.rescan_projects().unwrap();

            assert_eq!(names(&found), ["deep", "linked", "outer"]);
        }
    }

    #[test]
    fn skips_dependency_build_and_hidden_folders() {
        let f = fixture();
        for dir in [
            "node_modules",
            "target",
            "dist",
            "vendor",
            ".venv",
            ".cache",
        ] {
            repo(&f.root.join(dir).join("pkg"));
        }
        repo(&f.root.join("ok"));

        assert_eq!(names(&f.core.rescan_projects().unwrap()), ["ok"]);
    }

    #[test]
    fn a_missing_scan_root_is_ignored_and_tilde_means_the_user_home() {
        let tmp = tempfile::tempdir().unwrap();
        let user_home = tmp.path().join("user").canonicalize_or_create();
        repo(&user_home.join("custom-folder/mine"));
        repo(&user_home.join("AppData/Local/ignored"));
        let core = Core::open_with_user_home(tmp.path().join("oxide"), &user_home).unwrap();

        assert_eq!(names(&core.rescan_projects().unwrap()), ["mine"]);
    }

    #[test]
    fn rescan_picks_up_a_new_repository_and_keeps_existing_records() {
        let f = fixture();
        repo(&f.root.join("first"));
        let before = f.core.rescan_projects().unwrap();

        repo(&f.root.join("second"));
        let after = f.core.rescan_projects().unwrap();

        assert_eq!(names(&after), ["first", "second"]);
        let first = |ps: &[ProjectSummary]| ps.iter().find(|p| p.name == "first").unwrap().id;
        assert_eq!(first(&before), first(&after));
    }

    #[test]
    fn a_deleted_folder_shows_as_missing_and_keeps_its_record() {
        let f = fixture();
        repo(&f.root.join("gone"));
        let id = f.core.rescan_projects().unwrap()[0].id;

        fs::remove_dir_all(f.root.join("gone")).unwrap();
        let after = f.core.rescan_projects().unwrap();

        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, id);
        assert!(after[0].missing);
    }

    #[test]
    fn symlinked_paths_resolve_to_one_project() {
        if !crate::support::unix_only("symlinks") {
            return;
        }
        let f = fixture();
        repo(&f.root.join("real"));
        symlink(&f.root.join("real"), &f.root.join("alias"));
        let second_root = f._tmp.path().join("Projects");
        symlink(&f.root, &second_root);

        let found = f.core.rescan_projects().unwrap();

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].path, f.root.join("real").to_string_lossy());
    }

    #[test]
    fn symlink_loops_do_not_hang_the_scan() {
        if !crate::support::unix_only("symlinks") {
            return;
        }
        let f = fixture();
        fs::create_dir_all(f.root.join("a")).unwrap();
        symlink(&f.root, &f.root.join("a/back"));
        repo(&f.root.join("x"));

        assert_eq!(names(&f.core.rescan_projects().unwrap()), ["x"]);
    }

    #[test]
    fn configured_scan_roots_override_default_and_persist() {
        let tmp = tempfile::tempdir().unwrap();
        let user_home = tmp.path().join("user").canonicalize_or_create();
        let extra = tmp.path().join("other-drive").canonicalize_or_create();
        repo(&user_home.join("home-repo"));
        repo(&extra.join("drive-repo"));

        let core_home = tmp.path().join("oxide");
        let core = Core::open_with_user_home(&core_home, &user_home).unwrap();
        let saved = core
            .set_project_scan_roots(vec![
                extra.to_string_lossy().into_owned(),
                extra.to_string_lossy().into_owned(),
                "   ".to_string(),
            ])
            .unwrap();
        assert_eq!(saved, vec![extra.to_string_lossy().into_owned()]);
        assert_eq!(names(&core.rescan_projects().unwrap()), ["drive-repo"]);

        drop(core);
        let reopened = Core::open_with_user_home(&core_home, &user_home).unwrap();
        assert_eq!(
            reopened.project_scan_roots().unwrap(),
            vec![extra.to_string_lossy().into_owned()]
        );
    }

    #[test]
    fn discover_project_registers_repo_without_unhiding_hidden_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let user_home = tmp.path().join("user").canonicalize_or_create();
        let outside = tmp.path().join("outside/repo").canonicalize_or_create();
        repo(&outside);

        let core = Core::open_with_user_home(tmp.path().join("oxide"), &user_home).unwrap();
        let projects = core.discover_project(&outside.to_string_lossy()).unwrap();
        assert_eq!(names(&projects), ["repo"]);
    }
}
