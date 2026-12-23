//! The file contract on the OS the tests run on.
#![allow(clippy::unwrap_used, reason = "a failed unwrap is a test failure")]

use std::fs;
use std::path::Path;

use oxide_platform::fs::{copy_file, create_symlink, is_executable, make_executable};

/// Locks `path` the way the user can: read-only and, on macOS, "Locked" in Finder.
fn set_locked(path: &Path, locked: bool) {
    let chflags = |flag: &str| {
        if cfg!(target_os = "macos") {
            let status = oxide_platform::command::resolved_command("/usr/bin/chflags")
                .arg(flag)
                .arg(path)
                .status()
                .unwrap();
            assert!(status.success());
        }
    };
    if !locked {
        chflags("nouchg");
    }
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(locked);
    fs::set_permissions(path, permissions).unwrap();
    if locked {
        chflags("uchg");
    }
}

#[test]
fn a_copy_of_a_locked_file_can_be_moved() {
    let tmp = tempfile::tempdir().unwrap();
    let [from, copy, moved] = ["from", "copy", "moved"].map(|name| tmp.path().join(name));
    fs::write(&from, "contents").unwrap();
    set_locked(&from, true);

    let copied = copy_file(&from, &copy);
    set_locked(&from, false);
    copied.unwrap();
    fs::rename(&copy, &moved).unwrap();

    assert_eq!(fs::read_to_string(&moved).unwrap(), "contents");
    assert!(from.exists());
    set_locked(&moved, false);
}

#[test]
fn a_copy_can_be_run_when_the_original_can() {
    let tmp = tempfile::tempdir().unwrap();
    let [plain, script, copy] = ["plain", "script", "copy"].map(|name| tmp.path().join(name));
    fs::write(&plain, "").unwrap();
    fs::write(&script, "").unwrap();
    make_executable(&script).unwrap();
    copy_file(&script, &copy).unwrap();

    let runs = |path: &Path| is_executable(&fs::metadata(path).unwrap());
    assert!(!runs(&plain));
    // Windows runs a file by its extension.
    assert_eq!(runs(&copy), !cfg!(windows));
}

#[test]
fn a_link_keeps_what_it_says() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("folder")).unwrap();
    let link = tmp.path().join("link");
    match create_symlink(Path::new("folder"), &link, true) {
        Ok(()) => {
            assert_eq!(fs::read_link(&link).unwrap(), Path::new("folder"));
            assert!(link.is_dir());
        }
        // Without Developer Mode, Windows refuses links, and the caller is told.
        Err(err) => assert_eq!(std::env::consts::OS, "windows", "{err}"),
    }
}
