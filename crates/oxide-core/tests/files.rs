#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; fixtures start their own repositories and share state through plain mutexes"
)]
mod support;

use oxide_core::diag::SenderExt as _;
use oxide_core::{Core, FileEntry};
use std::fs;
use tempfile::tempdir;

fn setup() -> (tempfile::TempDir, Core, u32) {
    let dir = tempdir().unwrap();
    let core = Core::open(dir.path().join("home")).unwrap();
    let project = dir.path().join("proj");
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join(".gitignore"), "target/\n*.log\n").unwrap();
    fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(project.join("a.log"), "noise").unwrap();
    fs::create_dir_all(project.join("target")).unwrap();
    fs::write(project.join("target/out"), "x").unwrap();
    fs::write(project.join("README.md"), "# hi\n").unwrap();
    let id = core.add_project(&project.to_string_lossy()).unwrap().id;
    (dir, core, id)
}

fn names(entries: &[FileEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}

#[test]
fn lists_checkout_including_ignored_entries_but_not_dot_git() {
    let (_dir, core, project) = setup();
    let entries = core.list_dir(project, "").unwrap();
    // Directories first, then files, each sorted; `.gitignore`d `target/` and `a.log` still
    // exist on disk, so they are listed (a lecture recording ignored by git is still a file).
    assert_eq!(
        names(&entries),
        vec!["src", "target", ".gitignore", "README.md", "a.log"]
    );
    assert!(entries[0].is_dir);
    assert_eq!(entries[0].path, "src");
}

#[test]
fn lists_ignored_files_inside_a_nested_directory() {
    let (dir, core, project) = setup();
    let audio = dir.path().join("proj/lessons/audio");
    fs::create_dir_all(&audio).unwrap();
    fs::write(dir.path().join("proj/.gitignore"), "lessons/*/\n*.m4a\n").unwrap();
    fs::write(audio.join("lesson.m4a"), "x").unwrap();
    let entries = core.list_dir(project, "lessons/audio").unwrap();
    assert_eq!(names(&entries), vec!["lesson.m4a"]);
    assert_eq!(entries[0].path, "lessons/audio/lesson.m4a");
}

#[test]
fn lists_nested_directory() {
    let (_dir, core, project) = setup();
    let entries = core.list_dir(project, "src").unwrap();
    assert_eq!(names(&entries), vec!["main.rs"]);
    assert_eq!(entries[0].path, "src/main.rs");
}

#[test]
fn reads_file_content() {
    let (_dir, core, project) = setup();
    let file = core.read_file(project, "src/main.rs").unwrap();
    assert_eq!(file.content, "fn main() {}\n");
    assert!(!file.truncated && !file.binary);
}

#[test]
fn reads_complete_binary_files_in_projects_and_terminal_folders() {
    let (dir, core, project) = setup();
    let root = dir.path().join("proj");
    let payload = [0u8, 159, 146, 150, 0, 42];
    fs::write(root.join("blob.bin"), payload).unwrap();

    let project_read = core.read_binary_file(project, "blob.bin").unwrap();
    let loaded = project_read.loaded().expect("the small file is loaded");
    assert_eq!(loaded.bytes(), payload);
    assert_eq!(loaded.size(), payload.len() as u64);

    let folder = root.to_string_lossy().into_owned();
    let folder_read = core.read_folder_binary_file(&folder, "blob.bin").unwrap();
    let loaded = folder_read.loaded().expect("the small file is loaded");
    assert_eq!(loaded.bytes(), payload);
    assert_eq!(loaded.size(), payload.len() as u64);
}

#[test]
fn binary_reads_enforce_the_sixteen_mib_cap_without_returning_oversized_bytes() {
    let (dir, core, project) = setup();
    let root = dir.path().join("proj");
    fs::write(root.join("at-cap.bin"), vec![7u8; 16 * 1_048_576]).unwrap();
    fs::write(root.join("too-big.bin"), vec![8u8; 16 * 1_048_576 + 1]).unwrap();

    let at_cap = core.read_binary_file(project, "at-cap.bin").unwrap();
    let loaded = at_cap.loaded().expect("a file at the cap is loaded");
    assert_eq!(loaded.bytes().len(), 16 * 1_048_576);
    assert_eq!(loaded.size(), 16 * 1_048_576);

    let too_big = core.read_binary_file(project, "too-big.bin").unwrap();
    assert!(matches!(
        too_big,
        oxide_core::BinaryFileRead::TooLarge {
            size: 16_777_217,
            limit: 16_777_216,
        }
    ));
}

#[test]
fn truncates_large_files_and_flags_binary() {
    let (dir, core, project) = setup();
    let root = dir.path().join("proj");
    fs::write(root.join("big.txt"), "a".repeat(2_000_000)).unwrap();
    fs::write(root.join("blob.bin"), [0u8, 159, 146, 150]).unwrap();
    let big = core.read_file(project, "big.txt").unwrap();
    assert!(big.truncated);
    assert_eq!(big.size, 2_000_000);
    assert!(big.content.len() <= 1_048_576);
    let bin = core.read_file(project, "blob.bin").unwrap();
    assert!(bin.binary);
    assert!(bin.content.is_empty());
}

#[test]
fn rejects_paths_escaping_the_checkout() {
    let (dir, core, project) = setup();
    fs::write(dir.path().join("secret.txt"), "s").unwrap();
    assert!(core.read_file(project, "../secret.txt").is_err());
    assert!(core.read_binary_file(project, "../secret.txt").is_err());
    assert!(core.list_dir(project, "..").is_err());
    assert!(core.read_file(project, "/etc/passwd").is_err());
    assert!(core.read_binary_file(project, "/etc/passwd").is_err());
    let folder = dir.path().join("proj").to_string_lossy().into_owned();
    assert!(
        core.read_folder_binary_file(&folder, "../secret.txt")
            .is_err()
    );
    assert!(
        core.read_folder_binary_file(&folder, "/etc/passwd")
            .is_err()
    );
    if cfg!(unix) {
        support::symlink(
            &dir.path().join("secret.txt"),
            &dir.path().join("proj/link"),
        );
        assert!(core.read_file(project, "link").is_err());
        assert!(core.read_binary_file(project, "link").is_err());
        assert!(core.read_folder_binary_file(&folder, "link").is_err());
    }
}

#[test]
fn write_create_and_list_reject_paths_escaping_the_checkout() {
    let (dir, core, project) = setup();
    fs::write(dir.path().join("secret.txt"), "s").unwrap();
    assert!(core.write_file(project, "../secret.txt", "s", "x").is_err());
    assert!(core.write_file(project, "/etc/passwd", "", "x").is_err());
    assert!(core.create_file(project, "../new.txt").is_err());
    assert!(core.create_file(project, "/tmp/oxide-new.txt").is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("secret.txt")).unwrap(),
        "s"
    );
    if cfg!(unix) {
        support::symlink(dir.path(), &dir.path().join("proj/out"));
        assert!(core.list_dir(project, "out").is_err());
        assert!(core.create_file(project, "out/new.txt").is_err());
        assert!(
            core.write_file(project, "out/secret.txt", "s", "x")
                .is_err()
        );
        assert!(!dir.path().join("new.txt").exists());
    }
}

/// Runs `work` on a thread and fails if it blocks, as reading a FIFO without a writer does.
fn within_a_second<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        sender.tell(work());
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(1))
        .expect("the call blocked on a FIFO")
}

#[test]
fn reading_or_writing_a_fifo_in_the_checkout_is_an_error_instead_of_blocking() {
    if !support::unix_only("FIFOs from mkfifo") {
        return;
    }
    let (dir, core, project) = setup();
    let fifo = dir.path().join("proj/pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let core = std::sync::Arc::new(core);
    let reader = std::sync::Arc::clone(&core);
    assert!(within_a_second(move || reader.read_file(project, "pipe")).is_err());
    let binary_reader = std::sync::Arc::clone(&core);
    assert!(within_a_second(move || binary_reader.read_binary_file(project, "pipe")).is_err());
    let folder_reader = std::sync::Arc::clone(&core);
    let folder = dir.path().join("proj").to_string_lossy().into_owned();
    assert!(
        within_a_second(move || folder_reader.read_folder_binary_file(&folder, "pipe")).is_err()
    );
    let writer = std::sync::Arc::clone(&core);
    assert!(within_a_second(move || writer.write_file(project, "pipe", "", "x")).is_err());
}
