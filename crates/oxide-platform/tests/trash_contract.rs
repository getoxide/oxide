//! Contract tests for `oxide_platform::fs::move_to_trash` and `restore_from_trash` on temporary
//! folders. They use the real system Trash, so every item they trash has a unique synthetic name
//! and is put back (or, where the OS cannot put it back, left in the Trash like any other).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use oxide_platform::fs::{move_to_trash, restore_from_trash};

fn unique(name: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("oxide-trash-test-{name}-{}-{nanos}", std::process::id())
}

/// A folder outside the system temporary folder, on the volume of the user's home, so every OS
/// has a Trash for it (Linux keeps no Trash on a tmpfs `/tmp`).
fn scratch() -> tempfile::TempDir {
    let base = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("trash-tests");
    std::fs::create_dir_all(&base).unwrap();
    tempfile::tempdir_in(base).unwrap()
}

#[test]
fn a_trashed_file_leaves_its_folder_and_undo_puts_it_back() {
    let dir = scratch();
    let file = dir.path().join(unique("file.txt"));
    std::fs::write(&file, "synthetic").unwrap();

    let trashed = move_to_trash(&file).unwrap();

    assert!(!file.exists(), "the file is no longer in its folder");
    assert_eq!(trashed.original(), file.as_path());
    assert_eq!(
        trashed.can_restore(),
        !cfg!(windows),
        "only Windows trashes without Undo"
    );
    if !trashed.can_restore() {
        return;
    }
    restore_from_trash(&trashed).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "synthetic");
}

#[test]
fn a_trashed_folder_comes_back_with_everything_in_it() {
    let dir = scratch();
    let folder = dir.path().join(unique("folder"));
    std::fs::create_dir_all(folder.join("inner")).unwrap();
    std::fs::write(folder.join("inner").join("note.md"), "kept").unwrap();

    let trashed = move_to_trash(&folder).unwrap();

    assert!(!folder.exists());
    if !trashed.can_restore() {
        return;
    }
    restore_from_trash(&trashed).unwrap();
    assert_eq!(
        std::fs::read_to_string(folder.join("inner").join("note.md")).unwrap(),
        "kept"
    );
}

#[test]
fn trashing_a_missing_path_fails() {
    let dir = scratch();
    let missing = dir.path().join(unique("missing"));
    assert!(move_to_trash(&missing).is_err());
}

#[test]
fn undo_never_replaces_what_now_sits_at_the_original_path() {
    let dir = scratch();
    let file = dir.path().join(unique("taken.txt"));
    std::fs::write(&file, "old").unwrap();
    let trashed = move_to_trash(&file).unwrap();
    std::fs::write(&file, "new").unwrap();

    if trashed.can_restore() {
        assert!(restore_from_trash(&trashed).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        // Leave nothing of the test in the user's Trash.
        std::fs::remove_file(&file).unwrap();
        restore_from_trash(&trashed).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
    } else {
        assert!(restore_from_trash(&trashed).is_err());
    }
}
