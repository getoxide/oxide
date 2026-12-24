#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use oxide_core::{
    BinaryFileRead, Core, Error, LockExt as _, MAX_FILE_BYTES, MAX_MEDIA_BYTES, SecretError,
    SshAuthMode, SshConnectOptions, SshConnectOutcome, SshHostDraft, SshHostTarget,
    SshTrustedHostKey, System, TerminalFileTarget,
};
use support::ssh_server::{TestSshServer, TestSshServerConfig};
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

fn setup_connected_ssh_terminal(server: &TestSshServer) -> (tempfile::TempDir, Core, String, u32) {
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "box".to_owned(),
            address: "127.0.0.1".to_owned(),
            user: "alice".to_owned(),
            port: server.port().to_string(),
            auth_mode: SshAuthMode::Password,
            password: "pw".to_owned(),
            ..Default::default()
        },
    )
    .unwrap();

    let target = SshHostTarget::Oxide("box".to_owned());
    let (host, port, algorithm, key_base64) = match core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap()
    {
        SshConnectOutcome::HostKeyUnknown {
            host,
            port,
            algorithm,
            key_base64,
            ..
        } => (host, port, algorithm, key_base64),
        other => panic!("expected HostKeyUnknown, got {other:?}"),
    };
    let info = match core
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
    {
        SshConnectOutcome::Connected(info) => info,
        other => panic!("expected Connected, got {other:?}"),
    };
    let summary = core
        .open_ssh_terminal_in_cwd(&info.connection_key, 80, 24, None)
        .unwrap();
    (home, core, info.connection_key, summary.id)
}

#[test]
fn sftp_lists_remote_terminal_dirs_and_rejects_path_escapes() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    server.seed_dir("/home/test/src");
    server.seed_dir("/home/test/.git");
    server.seed_file("/home/test/.git/HEAD", b"ref: refs/heads/main\n", None);
    server.seed_file("/home/test/README.md", b"# Hello\n", None);
    server.seed_file("/home/test/src/main.rs", b"fn main() {}\n", None);
    server.seed_symlink("/home/test/escape", "/etc");

    let (_home, core, _conn_key, tid) = setup_connected_ssh_terminal(&server);

    let root_listing = core.list_terminal_dir(tid, "").unwrap();
    assert_eq!(root_listing.folder, "/home/test");
    let names: Vec<(&str, bool)> = root_listing
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.is_dir))
        .collect();
    assert!(names.contains(&("src", true)));
    assert!(names.contains(&("README.md", false)));
    assert!(!names.iter().any(|(n, _)| *n == ".git"));

    let sub_listing = core.list_terminal_dir(tid, "src").unwrap();
    assert_eq!(sub_listing.entries.len(), 1);
    assert_eq!(sub_listing.entries[0].path, "src/main.rs");

    assert!(matches!(
        core.list_terminal_dir(tid, "../etc"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        core.list_terminal_dir(tid, "/etc"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        core.list_terminal_dir(tid, "escape"),
        Err(Error::InvalidPath(_))
    ));
}

#[test]
fn sftp_crud_target_watch_and_reveal_behave_correctly() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    let (_home, core, conn_key, tid) = setup_connected_ssh_terminal(&server);
    let root = core.list_terminal_dir(tid, "").unwrap().folder;
    assert_eq!(root, "/home/test");

    // Create dir & file
    core.create_terminal_dir(tid, &root, "docs").unwrap();
    core.create_terminal_file(tid, &root, "docs/notes.md")
        .unwrap();
    assert!(server.remote_exists("/home/test/docs/notes.md"));

    // Rename
    core.rename_terminal_entry(tid, &root, "docs/notes.md", "docs/readme.md")
        .unwrap();
    assert!(!server.remote_exists("/home/test/docs/notes.md"));
    assert!(server.remote_exists("/home/test/docs/readme.md"));

    // Target resolution
    let target = core
        .terminal_file_target(tid, &root, "docs/readme.md")
        .unwrap();
    assert_eq!(
        target,
        TerminalFileTarget::Ssh {
            connection_key: conn_key,
            alias: "box".to_owned(),
            root: "/home/test".to_owned(),
            path: "docs/readme.md".to_owned(),
        }
    );

    // Path escape negatives on CRUD & target
    assert!(matches!(
        core.create_terminal_file(tid, &root, "../evil.txt"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        core.rename_terminal_entry(tid, &root, "docs/readme.md", "../evil.txt"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        core.delete_terminal_entry(tid, &root, "../etc/passwd"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        core.terminal_file_target(tid, &root, "../etc/passwd"),
        Err(Error::InvalidPath(_))
    ));

    // Delete directory recursively
    core.delete_terminal_entry(tid, &root, "docs").unwrap();
    assert!(!server.remote_exists("/home/test/docs/readme.md"));
    assert!(!server.remote_exists("/home/test/docs"));

    // Watch returns Ok(None) for remote without oxide-remote; reveal is refused
    assert!(
        core.watch_terminal_folders(tid, &root, &[String::new()])
            .unwrap()
            .is_none()
    );
    assert!(core.reveal_terminal_folder(tid).is_err());
    assert!(core.reveal_terminal_entry(tid, &root, "x").is_err());
}

#[test]
fn sftp_reads_writes_atomically_with_permissions_and_enforces_caps() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    server.seed_dir("/home/test/sub");
    server.seed_dir("/home/test/.git");
    server.seed_file("/home/test/.git/config", b"[core]\n", None);
    server.seed_file("/home/test/script.sh", b"#!/bin/sh\necho hi\n", Some(0o755));
    server.seed_file("/home/test/readonly.txt", b"locked", Some(0o444));
    server.seed_file("/home/test/sub/bin.png", b"\x89PNG\r\n\x1a\n\x00\x01", None);
    server.seed_file(
        "/home/test/huge.txt",
        &vec![b'a'; (MAX_FILE_BYTES + 100) as usize],
        None,
    );
    server.seed_file(
        "/home/test/huge.bin",
        &vec![0u8; (MAX_MEDIA_BYTES + 1) as usize],
        None,
    );

    let (_home, core, conn_key, _tid) = setup_connected_ssh_terminal(&server);
    let root = "/home/test";

    // Text read
    let text = core.read_ssh_file(&conn_key, root, "script.sh").unwrap();
    assert!(!text.binary);
    assert!(!text.truncated);
    assert_eq!(text.content, "#!/bin/sh\necho hi\n");

    // Truncated text read (> 1 MiB)
    let huge = core.read_ssh_file(&conn_key, root, "huge.txt").unwrap();
    assert!(huge.truncated);
    assert_eq!(huge.content.len() as u64, MAX_FILE_BYTES);

    // Binary detection in read_ssh_file
    let bin_text = core.read_ssh_file(&conn_key, root, "sub/bin.png").unwrap();
    assert!(bin_text.binary);
    assert!(bin_text.content.is_empty());

    // Binary media read (loaded vs TooLarge)
    let loaded = core
        .read_ssh_binary_file(&conn_key, root, "sub/bin.png")
        .unwrap();
    assert_eq!(
        loaded.loaded().unwrap().bytes(),
        b"\x89PNG\r\n\x1a\n\x00\x01"
    );

    let too_large = core
        .read_ssh_binary_file(&conn_key, root, "huge.bin")
        .unwrap();
    assert!(matches!(too_large, BinaryFileRead::TooLarge { .. }));

    // Atomic save preserving 0o755 permissions
    core.write_ssh_file(
        &conn_key,
        root,
        "script.sh",
        "#!/bin/sh\necho hi\n",
        "#!/bin/sh\necho bye\n",
    )
    .unwrap();
    let (saved_bytes, saved_perms) = server.read_remote_file("/home/test/script.sh").unwrap();
    assert_eq!(saved_bytes, b"#!/bin/sh\necho bye\n");
    assert_eq!(saved_perms & 0o777, 0o755);

    // Stale-disk conflict & read-only rejection
    assert!(
        core.write_ssh_file(&conn_key, root, "script.sh", "wrong", "new")
            .is_err()
    );
    assert!(
        core.write_ssh_file(&conn_key, root, "readonly.txt", "locked", "new")
            .is_err()
    );

    // Path-escape negatives
    assert!(matches!(
        core.read_ssh_file(&conn_key, root, "../etc/passwd"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        core.read_ssh_binary_file(&conn_key, root, "../etc/passwd"),
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        core.write_ssh_file(&conn_key, root, "../etc/passwd", "x", "y"),
        Err(Error::InvalidPath(_))
    ));

    // Bounded list & find (skipping .git)
    let (listed, complete) = core.list_ssh_files(&conn_key, root, 2).unwrap();
    assert_eq!(listed.len(), 2);
    assert!(!complete);

    let (all_listed, complete_all) = core.list_ssh_files(&conn_key, root, 100).unwrap();
    assert!(complete_all);
    assert!(!all_listed.iter().any(|p| p.contains(".git")));

    let found = core.find_ssh_files(&conn_key, root, "bin.png").unwrap();
    assert_eq!(found, vec!["sub/bin.png"]);
}

#[test]
fn ssh_terminal_tab_completion_lists_remote_dirs_and_files_over_sftp() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    server.seed_dir("/home/test/src");
    server.seed_file("/home/test/src/main.rs", b"fn main() {}\n", None);
    server.seed_file("/home/test/setup.sh", b"#!/bin/sh\n", None);

    let (_home, core, _conn_key, tid) = setup_connected_ssh_terminal(&server);

    // `cd s` completes directories only (`src/`), ignoring `setup.sh`.
    let cd_completion = core.complete_terminal(tid, "cd s", 4).unwrap();
    let cd_texts: Vec<&str> = cd_completion
        .matches
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(cd_texts, ["src/"]);
    assert_eq!(cd_completion.replacement_index, 3);
    assert_eq!(cd_completion.replacement_length, 1);

    // `cat src/m` completes remote files inside `src/`.
    let file_completion = core.complete_terminal(tid, "cat src/m", 9).unwrap();
    let file_texts: Vec<&str> = file_completion
        .matches
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(file_texts, ["src/main.rs"]);
    assert_eq!(file_completion.replacement_index, 4);
    assert_eq!(file_completion.replacement_length, 5);
}

#[test]
fn sftp_imports_dropped_files_and_folders_without_replacing_anything() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    server.seed_dir("/home/test/docs");
    server.seed_file("/home/test/docs/logo.png", b"theirs", None);
    server.seed_symlink("/home/test/escape", "/etc");
    let (_home, core, _conn_key, tid) = setup_connected_ssh_terminal(&server);
    let root = core.list_terminal_dir(tid, "").unwrap().folder;

    let desktop = tempdir().unwrap();
    let logo = desktop.path().join("logo.png");
    // Larger than one write, so the chunks have to arrive in order.
    let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&logo, &bytes).unwrap();
    std::fs::create_dir_all(desktop.path().join("kit/empty")).unwrap();
    std::fs::write(desktop.path().join("kit/a.txt"), "a").unwrap();
    let kit = desktop.path().join("kit");

    let script = kit.join("run.sh");
    std::fs::write(&script, "#!/bin/sh").unwrap();
    oxide_platform::fs::make_executable(&script).unwrap();
    std::fs::write(desktop.path().join("secret"), "private key").unwrap();
    support::symlink(std::path::Path::new("a.txt"), &kit.join("inside"));
    support::symlink(&desktop.path().join("secret"), &kit.join("outside"));

    let import = |dir: &str, source: &std::path::Path| {
        core.import_terminal_entries(tid, &root, dir, &[source.to_path_buf()])
            .and_then(|mut results| results.remove(0))
            .map(|entry| (entry.path, entry.skipped))
    };
    assert_eq!(import("", &logo).unwrap(), ("logo.png".into(), 0));
    assert_eq!(
        import("docs", &logo).unwrap(),
        ("docs/logo 2.png".into(), 0)
    );
    // The link that leaves the dropped folder is left out, and said so.
    assert_eq!(import("docs", &kit).unwrap(), ("docs/kit".into(), 1));
    assert!(!server.remote_exists("/home/test/docs/kit/outside"));

    let remote = |path: &str| server.sftp_file_bytes(path);
    assert_eq!(remote("/home/test/logo.png").unwrap(), bytes);
    assert_eq!(remote("/home/test/docs/logo.png").unwrap(), b"theirs");
    assert_eq!(remote("/home/test/docs/logo 2.png").unwrap(), bytes);
    assert_eq!(remote("/home/test/docs/kit/a.txt").unwrap(), b"a");
    assert_eq!(remote("/home/test/docs/kit/inside").unwrap(), b"a");
    let mode = |path: &str| server.sftp_permissions(path).unwrap() & 0o777;
    assert_eq!(mode("/home/test/docs/kit/a.txt"), 0o644);
    // Windows has no execute bit to send.
    let runnable = if cfg!(windows) { 0o644 } else { 0o755 };
    assert_eq!(mode("/home/test/docs/kit/run.sh"), runnable);
    assert!(server.remote_exists("/home/test/docs/kit/empty"));

    for dir in ["..", "/etc", "escape"] {
        assert!(
            matches!(import(dir, &logo), Err(Error::InvalidPath(_))),
            "importing into {dir:?}"
        );
    }
    assert!(import("docs", &desktop.path().join("gone")).is_err());

    let listed: Vec<String> = core
        .list_terminal_dir(tid, "docs")
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(listed, ["kit", "logo 2.png", "logo.png"]);
}
