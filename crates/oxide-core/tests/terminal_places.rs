//! A Terminal lives in a folder and belongs to the innermost known Project containing it, or to
//! none; Core works its place out again at each prompt (ADR-0023).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]
mod support;

use crossbeam_channel::{Receiver, RecvTimeoutError};
use oxide_core::{Core, ShellKind, TerminalPlace, TerminalSettings};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Fixture {
    _tmp: tempfile::TempDir,
    core: Core,
    /// The user's home folder, where a Terminal without a Project starts.
    home: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("user");
    std::fs::create_dir_all(&home).unwrap();
    let home = home.canonicalize().unwrap();
    let core = Core::open_with_user_home(tmp.path().join("oxide"), &home).unwrap();
    // A plain bash without the user's startup files, so nothing but the test moves the shell.
    core.set_terminal_settings(TerminalSettings {
        // Bash is not on Windows runners; the tests that start a shell there skip it anyway.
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
        _tmp: tmp,
        core,
        home,
    }
}

impl Fixture {
    /// A folder under the home holding a `.git`, as a Git repository has.
    fn repository(&self, name: &str) -> PathBuf {
        let folder = self.home.join(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        folder
    }

    fn add_project(&self, folder: &Path) -> u32 {
        self.core.add_project(&folder.to_string_lossy()).unwrap().id
    }

    /// A projectless Terminal on the home folder, its place stream (its first place read) and
    /// its output.
    fn terminal(&self) -> (u32, Receiver<TerminalPlace>, Receiver<Vec<u8>>) {
        let terminal = self.core.start_block_terminal(None).unwrap();
        let output = self.core.subscribe_terminal(terminal.id).unwrap();
        let places = self.core.subscribe_terminal_place(terminal.id).unwrap();
        let first = next_place(&places);
        assert_eq!(canonical(&first.folder), self.home);
        (terminal.id, places, output)
    }

    /// Runs `command` as a Command block and waits for its end.
    fn run(&self, terminal: u32, output: &Receiver<Vec<u8>>, command: &str, token: &str) {
        self.core
            .run_terminal_block(terminal, command, token)
            .unwrap();
        wait_for(output, &format!("{token};end;"));
    }
}

fn wait_for(output: &Receiver<Vec<u8>>, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = String::new();
    while !seen.contains(needle) {
        let left = deadline.saturating_duration_since(Instant::now());
        match output.recv_timeout(left) {
            Ok(chunk) => seen.push_str(&String::from_utf8_lossy(&chunk)),
            Err(_) => panic!("never saw {needle:?} in {seen:?}"),
        }
    }
}

fn next_place(places: &Receiver<TerminalPlace>) -> TerminalPlace {
    places
        .recv_timeout(Duration::from_secs(30))
        .expect("a place change")
}

fn no_place_change(places: &Receiver<TerminalPlace>, wait: Duration) {
    match places.recv_timeout(wait) {
        Err(RecvTimeoutError::Timeout) => {}
        other => panic!("expected no place change, got {other:?}"),
    }
}

fn cd(folder: &Path) -> String {
    format!("cd '{}'", folder.display())
}

fn canonical(path: &str) -> PathBuf {
    Path::new(path).canonicalize().unwrap()
}

#[test]
fn a_terminal_without_a_project_starts_in_the_home_folder_and_belongs_to_none() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();

    let terminal = f.core.start_block_terminal(None).unwrap();

    assert_eq!(canonical(&terminal.cwd), f.home);
    let place = f.core.terminal_place(terminal.id).unwrap();
    assert_eq!(canonical(&place.folder), f.home);
    assert_eq!(place.project_id, None);
    assert_eq!(place.repository, None);
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn a_terminal_in_a_scanned_repository_inside_another_joins_the_inner_project() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    f.repository("outer");
    let inner = f.repository("outer/client/inner");
    let projects = f.core.rescan_projects().unwrap();
    let (terminal, places, output) = f.terminal();

    f.run(terminal, &output, &cd(&inner), "inner");

    let place = next_place(&places);
    let joined = projects.iter().find(|p| Some(p.id) == place.project_id);
    assert_eq!(joined.map(|p| p.name.as_str()), Some("inner"));
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn a_terminal_joins_the_project_it_cds_into_and_leaves_it_when_it_cds_out() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let folder = f.repository("project");
    std::fs::create_dir_all(folder.join("src")).unwrap();
    let project = f.add_project(&folder);
    let (terminal, places, output) = f.terminal();

    f.run(terminal, &output, &cd(&folder.join("src")), "into");
    let inside = next_place(&places);
    assert_eq!(
        inside.project_id,
        Some(project),
        "a subfolder is in the Project"
    );
    assert_eq!(inside.repository, None);
    assert_eq!(canonical(&inside.folder), folder.join("src"));

    f.run(terminal, &output, "true", "stay");
    no_place_change(&places, Duration::from_millis(500));

    f.run(terminal, &output, &cd(&f.home), "out");
    let outside = next_place(&places);
    assert_eq!(outside.project_id, None);
    assert_eq!(f.core.terminal_place(terminal).unwrap(), outside);
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn inside_a_project_nested_in_another_the_terminal_belongs_to_the_inner_one() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let outer_folder = f.repository("outer");
    let inner_folder = f.repository("outer/vendor/inner");
    let outer = f.add_project(&outer_folder);
    let inner = f.add_project(&inner_folder);
    let (terminal, places, output) = f.terminal();

    f.run(terminal, &output, &cd(&inner_folder), "inner");
    assert_eq!(next_place(&places).project_id, Some(inner));
    f.run(terminal, &output, "cd ../..", "outer");
    assert_eq!(next_place(&places).project_id, Some(outer));
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn membership_changes_only_when_the_running_block_ends() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let folder = f.repository("project");
    let project = f.add_project(&folder);
    let (terminal, places, output) = f.terminal();

    f.core
        .run_terminal_block(terminal, &format!("{}; sleep 1", cd(&folder)), "slow")
        .unwrap();
    wait_for(&output, "slow;start");
    no_place_change(&places, Duration::from_millis(500));
    assert_eq!(f.core.terminal_place(terminal).unwrap().project_id, None);

    let joined = next_place(&places);
    assert_eq!(joined.project_id, Some(project), "the block's end counts");
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn a_hidden_project_groups_no_terminal() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("user").join("hidden");
    std::fs::create_dir_all(home.join(".git")).unwrap();
    {
        let core = Core::open(tmp.path().join("oxide")).unwrap();
        core.add_project(&home.to_string_lossy()).unwrap();
    }
    let db = rusqlite::Connection::open(tmp.path().join("oxide").join("oxide.db")).unwrap();
    db.execute("UPDATE projects SET hidden = 1", []).unwrap();
    drop(db);
    let core = Core::open_with_user_home(tmp.path().join("oxide"), &home).unwrap();

    let terminal = core.start_block_terminal(None).unwrap();

    let place = core.terminal_place(terminal.id).unwrap();
    assert_eq!(
        place.project_id, None,
        "a hidden Project groups no Terminal"
    );
    assert_eq!(
        canonical(place.repository.as_deref().unwrap()),
        home.canonicalize().unwrap(),
        "its repository can be added again"
    );
    core.close_terminal(terminal.id).unwrap();
}

#[test]
fn add_as_project_registers_the_repository_root_and_the_terminal_joins_it() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let folder = f.repository("tool");
    std::fs::create_dir_all(folder.join("deep/er")).unwrap();
    let (terminal, places, output) = f.terminal();

    f.run(terminal, &output, &cd(&folder.join("deep/er")), "repo");
    let unknown = next_place(&places);
    assert_eq!(
        unknown.project_id, None,
        "only known Projects group Terminals"
    );
    assert_eq!(canonical(unknown.repository.as_deref().unwrap()), folder);

    let project = f.core.add_terminal_project(terminal).unwrap();

    assert_eq!(canonical(&project.path), folder, "the repository root");
    let joined = next_place(&places);
    assert_eq!(joined.project_id, Some(project.id));
    assert_eq!(joined.repository, None);
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn add_as_project_refuses_an_unknown_terminal_and_one_outside_a_repository() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let terminal = f.core.start_block_terminal(None).unwrap();

    assert!(f.core.add_terminal_project(terminal.id + 1000).is_err());
    assert!(
        f.core.add_terminal_project(terminal.id).is_err(),
        "the home folder is in no repository"
    );
    assert!(f.core.list_projects().unwrap().is_empty());
    f.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn a_terminal_cannot_start_in_an_unknown_project_and_places_need_a_known_terminal() {
    let f = fixture();

    assert!(f.core.start_block_terminal(Some(4242)).is_err());
    assert!(f.core.terminal_place(4242).is_err());
    assert!(f.core.subscribe_terminal_place(4242).is_err());
}

#[test]
fn a_command_marks_the_project_the_terminal_is_in_now_acted_upon() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let folder = f.repository("project");
    let project = f.add_project(&folder);
    let (terminal, places, output) = f.terminal();
    f.run(terminal, &output, "true", "home");
    assert!(!f.core.project_acted_upon(project).unwrap());

    f.run(terminal, &output, &cd(&folder), "into");
    next_place(&places);
    f.run(terminal, &output, "true", "act");

    assert!(f.core.project_acted_upon(project).unwrap());
    f.core.close_terminal(terminal).unwrap();
}
