//! The sidebar's Files view shows the selected Terminal's folder: Core lists it, creates files in
//! it and maps them to their Project, always inside the folder the shell is in now.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]
mod support;

use crossbeam_channel::Receiver;
use oxide_core::{Core, Error, LockExt as _, ShellKind, System, TerminalSettings};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct RecordingSystem {
    revealed: Mutex<Vec<PathBuf>>,
}

impl System for RecordingSystem {
    fn reveal_in_finder(&self, path: &Path) {
        self.revealed.lock_recover().push(path.into());
    }
}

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
        shell: if cfg!(windows) {
            ShellKind::Default
        } else {
            ShellKind::Bash
        },
        load_user_config: false,
    })
    .unwrap();
    Fixture {
        _tmp: tmp,
        core,
        home,
    }
}

impl Fixture {
    /// A projectless Terminal on the home folder and its output.
    fn terminal(&self) -> (u32, Receiver<Vec<u8>>) {
        let terminal = self.core.start_block_terminal(None).unwrap();
        let output = self.core.subscribe_terminal(terminal.id).unwrap();
        (terminal.id, output)
    }

    fn run(&self, terminal: u32, output: &Receiver<Vec<u8>>, command: &str, token: &str) {
        self.core
            .run_terminal_block(terminal, command, token)
            .unwrap();
        wait_for(output, &format!("{token};end;"));
    }

    fn folder(&self, terminal: u32) -> String {
        self.core.terminal_place(terminal).unwrap().folder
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

fn cd(folder: &Path) -> String {
    format!("cd '{}'", folder.display())
}

fn names(core: &Core, terminal: u32, path: &str) -> Vec<String> {
    core.list_terminal_dir(terminal, path)
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.path)
        .collect()
}

#[test]
fn the_listing_follows_the_terminal_into_each_folder_it_cds_to() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    std::fs::create_dir_all(f.home.join("one/nested")).unwrap();
    std::fs::write(f.home.join("one/a.txt"), "").unwrap();
    std::fs::create_dir_all(f.home.join("two")).unwrap();
    std::fs::write(f.home.join("two/b.txt"), "").unwrap();
    let (terminal, output) = f.terminal();

    f.run(terminal, &output, &cd(&f.home.join("one")), "one");
    let listing = f.core.list_terminal_dir(terminal, "").unwrap();
    assert_eq!(listing.folder, f.folder(terminal));
    assert_eq!(names(&f.core, terminal, ""), ["nested", "a.txt"]);

    f.run(terminal, &output, "touch nested/c.txt", "touch");
    assert_eq!(names(&f.core, terminal, "nested"), ["nested/c.txt"]);

    f.run(terminal, &output, "cd ../two", "two");
    assert_eq!(names(&f.core, terminal, ""), ["b.txt"]);
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn a_path_that_leaves_the_terminal_folder_is_refused() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    std::fs::create_dir_all(f.home.join("inside")).unwrap();
    std::fs::write(f.home.join("secret.txt"), "").unwrap();
    let (terminal, output) = f.terminal();
    f.run(terminal, &output, &cd(&f.home.join("inside")), "in");
    let folder = f.folder(terminal);
    let outside = f.home.join("secret.txt").to_string_lossy().into_owned();

    for path in ["..", "../secret.txt", outside.as_str()] {
        assert!(
            matches!(
                f.core.list_terminal_dir(terminal, path),
                Err(Error::InvalidPath(_))
            ),
            "listing {path:?}"
        );
        assert!(
            f.core
                .terminal_file_in_project(terminal, &folder, path)
                .is_err(),
            "mapping {path:?}"
        );
    }
    for path in ["../escaped.txt", "/tmp/oxide-escaped.txt", ""] {
        assert!(
            f.core
                .create_terminal_file(terminal, &folder, path)
                .is_err(),
            "creating {path:?}"
        );
    }
    assert!(!f.home.join("escaped.txt").exists());
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn revealing_an_entry_shows_that_file_not_just_the_folder() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let system = Arc::new(RecordingSystem::default());
    f.core.set_system(system.clone());
    std::fs::create_dir_all(f.home.join("assets/icons")).unwrap();
    std::fs::write(f.home.join("assets/icons/app.svg"), "<svg/>").unwrap();
    let (terminal, output) = f.terminal();
    f.run(terminal, &output, &cd(&f.home), "home");
    let folder = f.folder(terminal);

    f.core
        .reveal_terminal_entry(terminal, &folder, "assets/icons/app.svg")
        .unwrap();
    f.core
        .reveal_terminal_entry(terminal, &folder, "assets/icons")
        .unwrap();
    let home = f.home.canonicalize().unwrap();
    assert_eq!(
        system.revealed.lock_recover().as_slice(),
        [home.join("assets/icons/app.svg"), home.join("assets/icons")]
    );

    assert!(matches!(
        f.core
            .reveal_terminal_entry(terminal, &folder, "../outside"),
        Err(Error::InvalidPath(_))
    ));
    assert_eq!(system.revealed.lock_recover().len(), 2);
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn revealing_a_code_file_shows_it_inside_its_project_or_folder() {
    let f = fixture();
    let system = Arc::new(RecordingSystem::default());
    f.core.set_system(system.clone());
    let repo = f.home.join("repo");
    std::fs::create_dir_all(repo.join("assets")).unwrap();
    std::fs::write(repo.join("assets/logo.png"), [0_u8, 1, 2]).unwrap();
    let project = f.core.add_project(repo.to_str().unwrap()).unwrap();

    f.core
        .reveal_project_file(project.id, "assets/logo.png")
        .unwrap();
    f.core
        .reveal_folder_file(repo.to_str().unwrap(), "assets/logo.png")
        .unwrap();
    // Core reveals a plain path, never Windows' verbatim `\\?\` form.
    let file = dunce::canonicalize(&repo).unwrap().join("assets/logo.png");
    assert_eq!(
        system.revealed.lock_recover().as_slice(),
        [file.clone(), file]
    );

    assert!(matches!(
        f.core.reveal_project_file(project.id, "../outside"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        f.core
            .reveal_folder_file(repo.to_str().unwrap(), "../outside"),
        Err(Error::InvalidPath(_))
    ));
    assert_eq!(system.revealed.lock_recover().len(), 2);
}

#[test]
fn deleting_an_entry_moves_it_to_the_trash_and_undo_puts_it_back() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    std::fs::create_dir_all(f.home.join("drafts/old")).unwrap();
    std::fs::write(f.home.join("drafts/old/note.md"), "synthetic").unwrap();
    let (terminal, output) = f.terminal();
    f.run(terminal, &output, &cd(&f.home.join("drafts")), "drafts");
    let folder = f.folder(terminal);

    let trashed = f
        .core
        .trash_terminal_entry(terminal, &folder, "old")
        .unwrap();
    assert!(!f.home.join("drafts/old").exists());
    assert_eq!(names(&f.core, terminal, ""), Vec::<String>::new());

    if trashed.can_restore() {
        f.core.restore_trashed_entry(&trashed).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.home.join("drafts/old/note.md")).unwrap(),
            "synthetic"
        );
        assert_eq!(names(&f.core, terminal, ""), ["old"]);
    }
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn trashing_a_symlink_trashes_the_link_and_keeps_its_target() {
    if !support::unix_only("a POSIX shell and symlinks") {
        return;
    }
    let f = fixture();
    std::fs::create_dir_all(f.home.join("linked/src")).unwrap();
    std::fs::write(f.home.join("linked/src/main.rs"), "synthetic").unwrap();
    support::symlink(Path::new("src"), &f.home.join("linked/link"));
    let (terminal, output) = f.terminal();
    f.run(terminal, &output, &cd(&f.home.join("linked")), "linked");
    let folder = f.folder(terminal);

    let trashed = f
        .core
        .trash_terminal_entry(terminal, &folder, "link")
        .unwrap();
    assert!(
        std::fs::symlink_metadata(f.home.join("linked/link")).is_err(),
        "the link is gone"
    );
    assert_eq!(
        std::fs::read_to_string(f.home.join("linked/src/main.rs")).unwrap(),
        "synthetic",
        "the target stays in place"
    );
    assert_eq!(trashed.original().file_name().unwrap(), "link");

    if trashed.can_restore() {
        f.core.restore_trashed_entry(&trashed).unwrap();
        assert!(
            std::fs::symlink_metadata(f.home.join("linked/link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn trashing_refuses_the_folder_itself_and_paths_that_leave_it() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    std::fs::create_dir_all(f.home.join("inside")).unwrap();
    std::fs::write(f.home.join("keep.txt"), "").unwrap();
    let (terminal, output) = f.terminal();
    f.run(terminal, &output, &cd(&f.home.join("inside")), "in");
    let folder = f.folder(terminal);

    for path in ["", ".", "..", "../keep.txt", "missing.txt"] {
        assert!(
            f.core
                .trash_terminal_entry(terminal, &folder, path)
                .is_err(),
            "trashing {path:?}"
        );
    }
    assert!(f.home.join("keep.txt").exists());
    assert!(f.home.join("inside").exists());
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn a_file_is_created_only_in_the_folder_the_caller_saw() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    std::fs::create_dir_all(f.home.join("seen/sub")).unwrap();
    let (terminal, output) = f.terminal();
    f.run(terminal, &output, &cd(&f.home.join("seen")), "seen");
    let folder = f.folder(terminal);

    f.core
        .create_terminal_file(terminal, &folder, "sub/new.txt")
        .unwrap();
    assert!(f.home.join("seen/sub/new.txt").is_file());
    assert!(
        f.core
            .create_terminal_file(terminal, &folder, "sub/new.txt")
            .is_err(),
        "an existing file is not replaced"
    );

    f.run(terminal, &output, "cd ..", "moved");
    assert!(matches!(
        f.core.create_terminal_file(terminal, &folder, "late.txt"),
        Err(Error::InvalidPath(_))
    ));
    assert!(!f.home.join("late.txt").exists());
    assert!(!f.home.join("seen/late.txt").exists());

    assert!(f.core.create_terminal_file(9999, &folder, "x.txt").is_err());
    assert!(f.core.reveal_terminal_folder(9999).is_err());
    assert!(f.core.watch_terminal_folders(9999, &folder, &[]).is_err());
    assert!(f.core.list_terminal_dir(9999, "").is_err());
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn the_watcher_sees_entries_change_in_watched_folders_only_while_the_shell_stays() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    std::fs::create_dir_all(f.home.join("watched/open/deep")).unwrap();
    let (terminal, output) = f.terminal();
    f.run(terminal, &output, &cd(&f.home.join("watched")), "watched");
    let folder = f.folder(terminal);

    let watcher = f
        .core
        .watch_terminal_folders(
            terminal,
            &folder,
            &[
                "open".to_string(),
                "..".to_string(),
                f.home.to_string_lossy().into_owned(),
            ],
        )
        .unwrap()
        .expect("the system watches the folder");
    // A fresh watcher may report its own setup; start from a quiet state.
    std::thread::sleep(Duration::from_millis(300));
    watcher.take_changed();

    // Folders outside the Terminal's folder are skipped, not watched.
    std::fs::write(f.home.join("outside.txt"), "x").unwrap();
    std::fs::write(f.home.join("watched/open/deep/nested.txt"), "x").unwrap();
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        !watcher.take_changed(),
        "a folder outside or below the watched ones is not reported"
    );

    std::fs::write(f.home.join("watched/open/new.txt"), "x").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !watcher.take_changed() {
        assert!(
            Instant::now() < deadline,
            "a new file in a watched folder is never reported"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!watcher.take_changed(), "a change is reported once");

    f.run(terminal, &output, "cd ..", "moved");
    assert!(matches!(
        f.core.watch_terminal_folders(terminal, &folder, &[]),
        Err(Error::InvalidPath(_))
    ));
    f.core.close_terminal(terminal).unwrap();
}

#[test]
fn a_file_maps_to_the_innermost_project_holding_it() {
    if !support::unix_only("a POSIX shell") {
        return;
    }
    let f = fixture();
    let project_folder = f.home.join("project");
    std::fs::create_dir_all(project_folder.join(".git")).unwrap();
    std::fs::create_dir_all(project_folder.join("src")).unwrap();
    std::fs::write(project_folder.join("src/main.rs"), "").unwrap();
    std::fs::write(f.home.join("loose.txt"), "").unwrap();
    let project = f
        .core
        .add_project(&project_folder.to_string_lossy())
        .unwrap()
        .id;
    let (terminal, output) = f.terminal();

    let home = f.folder(terminal);
    assert_eq!(
        f.core
            .terminal_file_in_project(terminal, &home, "loose.txt")
            .unwrap(),
        None
    );
    assert_eq!(
        f.core
            .terminal_file_in_project(terminal, &home, "project/src/main.rs")
            .unwrap(),
        Some((project, "src/main.rs".to_string()))
    );

    f.run(terminal, &output, &cd(&project_folder.join("src")), "src");
    let src = f.folder(terminal);
    assert_eq!(
        f.core
            .terminal_file_in_project(terminal, &src, "main.rs")
            .unwrap(),
        Some((project, "src/main.rs".to_string()))
    );
    assert!(
        f.core
            .terminal_file_in_project(terminal, &home, "main.rs")
            .is_err(),
        "a folder the shell left is refused"
    );

    // `terminal_file_target` falls back to the Terminal's folder outside every Project.
    assert_eq!(
        f.core
            .terminal_file_target(terminal, &src, "main.rs")
            .unwrap(),
        oxide_core::TerminalFileTarget::Project {
            project_id: project,
            path: "src/main.rs".to_string(),
        }
    );
    f.run(terminal, &output, &cd(&f.home), "home");
    let home_again = f.folder(terminal);
    assert_eq!(
        f.core
            .terminal_file_target(terminal, &home_again, "loose.txt")
            .unwrap(),
        oxide_core::TerminalFileTarget::Folder {
            root: home_again.clone(),
            path: "loose.txt".to_string(),
        }
    );
    f.core
        .write_folder_file(&home_again, "loose.txt", "", "hello home")
        .unwrap();
    assert_eq!(
        f.core
            .read_folder_file(&home_again, "loose.txt")
            .unwrap()
            .content,
        "hello home"
    );
    assert!(
        f.core
            .read_folder_file(&home_again, "../escape.txt")
            .is_err(),
        "folder file reads may not escape root"
    );

    f.core.close_terminal(terminal).unwrap();
}
