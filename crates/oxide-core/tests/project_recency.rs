//! A Project is used when one of its Terminals is opened or selected; the New Terminal picker
//! lists the used ones first, most recent first.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]
mod support;

use oxide_core::{Core, ShellKind, TerminalSettings};
use std::path::PathBuf;

struct Fixture {
    _tmp: tempfile::TempDir,
    core: Core,
    home: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("user");
    std::fs::create_dir_all(&home).unwrap();
    let home = home.canonicalize().unwrap();
    let core = Core::open_with_user_home(tmp.path().join("oxide"), &home).unwrap();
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
    fn project(&self, name: &str) -> u32 {
        let folder = self.home.join(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        self.core.add_project(&folder.to_string_lossy()).unwrap().id
    }

    fn last_used(&self, id: u32) -> Option<String> {
        self.core
            .list_projects()
            .unwrap()
            .into_iter()
            .find(|project| project.id == id)
            .expect("a known Project")
            .last_used
    }
}

#[test]
fn a_new_project_has_never_been_used() {
    let fixture = fixture();
    let id = fixture.project("fresh");

    assert_eq!(fixture.last_used(id), None);
}

#[test]
fn selecting_a_terminal_of_a_project_marks_it_used_now() {
    let fixture = fixture();
    let older = fixture.project("older");
    let newer = fixture.project("newer");

    fixture.core.mark_project_used(older).unwrap();
    let first = fixture.last_used(older).expect("used");
    std::thread::sleep(std::time::Duration::from_millis(5));
    let returned = fixture.core.mark_project_used(newer).unwrap();

    assert_eq!(returned.id, newer);
    let second = fixture.last_used(newer).expect("used");
    assert_eq!(returned.last_used.as_deref(), Some(second.as_str()));
    assert!(second > first, "{second} is not after {first}");
    assert_eq!(fixture.last_used(older), Some(first));
}

#[test]
fn marking_an_unknown_project_used_fails_and_changes_nothing() {
    let fixture = fixture();
    let id = fixture.project("known");

    assert!(fixture.core.mark_project_used(id + 100).is_err());
    assert_eq!(fixture.last_used(id), None);
}

#[test]
fn opening_a_terminal_in_a_project_marks_it_used() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let fixture = fixture();
    let id = fixture.project("work");

    let terminal = fixture.core.start_block_terminal(Some(id)).unwrap();

    assert!(fixture.last_used(id).is_some());
    fixture.core.close_terminal(terminal.id).unwrap();
}

#[test]
fn opening_a_terminal_in_an_unknown_project_fails_and_marks_nothing() {
    let fixture = fixture();
    let id = fixture.project("known");

    assert!(fixture.core.start_block_terminal(Some(id + 100)).is_err());
    assert_eq!(fixture.last_used(id), None);
}
