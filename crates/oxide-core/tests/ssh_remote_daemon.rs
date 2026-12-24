#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use oxide_core::{
    Core, LockExt as _, SecretError, SshAuthMode, SshConnectOptions, SshConnectOutcome,
    SshHostDraft, SshHostTarget, SshTransportMode, SshTrustedHostKey, System,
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

fn oxide_remote_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let exe_name = if cfg!(windows) {
            "oxide-remote.exe"
        } else {
            "oxide-remote"
        };
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
        let target_dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| workspace_root.join("target"));
        let bin = target_dir.join("debug").join(exe_name);
        let status = oxide_platform::command::os_command("cargo")
            .args(["build", "-p", "oxide-remote", "--bin", "oxide-remote"])
            .current_dir(workspace_root)
            .status()
            .unwrap();
        assert!(status.success(), "building oxide-remote failed");
        assert!(bin.is_file(), "missing oxide-remote at {}", bin.display());
        bin
    })
    .clone()
}

fn save_host(core: &Core, alias: &str, port: u16, persistent: bool) {
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: alias.to_owned(),
            address: "127.0.0.1".to_owned(),
            user: "alice".to_owned(),
            port: port.to_string(),
            auth_mode: SshAuthMode::Password,
            password: "pw".to_owned(),
            persistent_session: persistent,
            ..Default::default()
        },
    )
    .unwrap();
}

fn connect_trusting_host(core: &Core, alias: &str) -> oxide_core::SshConnectionInfo {
    let target = SshHostTarget::Oxide(alias.to_owned());
    let first = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap();
    let (host, port, algorithm, key_base64) = match first {
        SshConnectOutcome::HostKeyUnknown {
            host,
            port,
            algorithm,
            key_base64,
            ..
        } => (host, port, algorithm, key_base64),
        SshConnectOutcome::Connected(info) => return info,
        other => panic!("unexpected outcome: {other:?}"),
    };
    match core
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
    }
}

fn wait_for_bytes(
    rx: &crossbeam_channel::Receiver<Vec<u8>>,
    needle: &[u8],
    timeout: Duration,
) -> Vec<u8> {
    let mut collected = Vec::new();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
            collected.extend_from_slice(&chunk);
            if collected.windows(needle.len()).any(|w| w == needle) {
                return collected;
            }
        }
    }
    panic!(
        "timed out waiting for {:?} in {:?}",
        String::from_utf8_lossy(needle),
        String::from_utf8_lossy(&collected)
    );
}

#[test]
fn core_connects_with_real_oxide_remote_and_survives_disconnect_reattach() {
    // `oxide-remote` is a Unix-domain-socket daemon targeting Linux and macOS remote hosts;
    // `core_receives_out_of_band_cwd_foreground_offline_osc_7501_and_live_watch_from_oxide_remote`
    // exercises `RemoteDaemon` over in-process stdio across all three client OSes.
    if cfg!(windows) {
        return;
    }
    let sock_dir = tempdir().unwrap();
    let sock_path = sock_dir.path().join("daemon.sock");
    let cfg = TestSshServerConfig::new("alice")
        .with_password("pw")
        .with_uname("Linux x86_64")
        .with_remote_daemon(oxide_remote_bin(), sock_path);
    let server = TestSshServer::start(cfg);

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    save_host(&core, "persist-box", server.port(), true);

    let info = connect_trusting_host(&core, "persist-box");
    assert_eq!(info.transport_mode, SshTransportMode::Persistent);

    let term = core
        .open_ssh_terminal_in_cwd(&info.connection_key, 80, 24, None)
        .unwrap();
    let remote_id = term
        .remote_session_id
        .clone()
        .expect("expected persistent remote_session_id");
    let rx = core.subscribe_terminal(term.id).unwrap();

    core.write_terminal(
        term.id,
        b"OXIDE_STATE=kept99\nprintf '\\033[>1u\\033]7501;working\\007PERSIST_%s\\n' 'OK'\n",
    )
    .unwrap();
    let out = wait_for_bytes(&rx, b"PERSIST_OK", Duration::from_secs(5));
    assert!(out.windows(b"\x1b[>1u".len()).any(|w| w == b"\x1b[>1u"));
    assert!(
        out.windows(b"\x1b]7501;working\x07".len())
            .any(|w| w == b"\x1b]7501;working\x07")
    );

    // Explicit disconnect keeps remote PTY alive.
    core.disconnect_ssh_host(&info.connection_key).unwrap();
    assert!(!core.is_ssh_host_connected(&info.connection_key));

    // Reconnect and discover live session.
    let reconnected = connect_trusting_host(&core, "persist-box");
    assert_eq!(reconnected.transport_mode, SshTransportMode::Persistent);
    let sessions = core
        .list_remote_ssh_sessions(&reconnected.connection_key)
        .unwrap();
    assert!(
        sessions
            .iter()
            .any(|s| s.session_id == remote_id && s.alive)
    );

    let reattached = core
        .attach_ssh_terminal(&reconnected.connection_key, &remote_id, 90, 30)
        .unwrap();
    let rx2 = core.subscribe_terminal(reattached.id).unwrap();
    let replay = wait_for_bytes(&rx2, b"PERSIST_OK", Duration::from_secs(5));
    assert!(replay.windows(b"\x1b[>1u".len()).any(|w| w == b"\x1b[>1u"));
    assert!(
        replay
            .windows(b"\x1b]7501;working\x07".len())
            .any(|w| w == b"\x1b]7501;working\x07")
    );

    core.write_terminal(reattached.id, b"echo $OXIDE_STATE\n")
        .unwrap();
    wait_for_bytes(&rx2, b"kept99", Duration::from_secs(5));

    // Explicit close terminates remote PTY inside oxide-remote.
    core.close_terminal(reattached.id).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let remaining = core
        .list_remote_ssh_sessions(&reconnected.connection_key)
        .unwrap();
    assert!(
        !remaining.iter().any(|s| s.session_id == remote_id),
        "closed terminal should be terminated in oxide-remote"
    );
}

#[test]
fn core_receives_out_of_band_cwd_foreground_offline_osc_7501_and_live_watch_from_oxide_remote() {
    let daemon = Arc::new(oxide_remote::daemon::RemoteDaemon::new());
    let daemon_stdio = Arc::clone(&daemon);
    let cfg = TestSshServerConfig::new("alice")
        .with_password("pw")
        .with_uname("Linux x86_64")
        .with_in_process_remote_stdio(Arc::new(move |stream| {
            let reader = stream.try_clone().unwrap();
            oxide_core::diag::best_effort(
                "serve test oxide-remote io",
                daemon_stdio.handle_io(reader, stream),
            );
        }));
    let server = TestSshServer::start(cfg);

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let watched_dir = tempdir().unwrap();
    let watched_path = watched_dir.path().to_string_lossy().into_owned();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    save_host(&core, "oob-box", server.port(), true);

    let info = connect_trusting_host(&core, "oob-box");
    assert_eq!(info.transport_mode, SshTransportMode::Persistent);

    let term = core
        .open_ssh_terminal_in_cwd(&info.connection_key, 80, 24, None)
        .unwrap();
    let remote_id = term.remote_session_id.clone().unwrap();
    let out_rx = core.subscribe_terminal(term.id).unwrap();
    let place_rx = core.subscribe_terminal_place(term.id).unwrap();
    let remote_rx = core.subscribe_terminal_remote_events(term.id).unwrap();

    // 1. Out-of-band cwd & foreground process tree push (without mutating PTY output).
    daemon.push_session_inspection(
        &remote_id,
        Some("/tmp/remote-project".to_owned()),
        vec!["node".to_owned(), "claude".to_owned()],
    );

    let mut saw_place = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(place) = place_rx.recv_timeout(Duration::from_millis(50))
            && place.folder == "/tmp/remote-project"
        {
            saw_place = true;
            break;
        }
    }
    assert!(
        saw_place,
        "expected out-of-band cwd update to /tmp/remote-project"
    );

    let event = remote_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        event,
        oxide_core::RemoteTerminalEvent::ForegroundPrograms(vec![
            "node".to_owned(),
            "claude".to_owned()
        ])
    );
    assert_eq!(
        core.terminal_running_programs(&[term.id]),
        vec!["claude".to_owned(), "node".to_owned()]
    );
    // PTY output stream was never mutated with fake markers.
    let mut pty_bytes = Vec::new();
    while let Ok(chunk) = out_rx.try_recv() {
        pty_bytes.extend_from_slice(&chunk);
    }
    assert!(
        !pty_bytes
            .windows(b"/tmp/remote-project".len())
            .any(|w| w == b"/tmp/remote-project")
    );

    // 2. Live remote filesystem watching via oxide-remote.
    let watcher = core
        .watch_ssh_folders(&info.connection_key, &watched_path, &[String::new()])
        .unwrap()
        .expect("expected oxide-remote FolderWatcher");
    // Nothing tells the client that the remote watch has started, and an edit made before that is
    // never reported: keep editing until one is.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_change = false;
    while !saw_change && Instant::now() < deadline {
        std::fs::write(watched_dir.path().join("edited.rs"), b"fn main() {}\n").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        saw_change = watcher.take_changed();
    }
    assert!(saw_change, "expected live remote WatchChanged notification");
    drop(watcher);

    // 3. Offline OSC 7501 transition while disconnected is preserved and replayed on reattach.
    core.disconnect_ssh_host(&info.connection_key).unwrap();
    daemon.push_session_output(
        &remote_id,
        b"\x1b]7501;state=working\x07\x1b]7501;state=blocked:kind=permission\x07",
    );

    let reconnected = connect_trusting_host(&core, "oob-box");
    let reattached = core
        .attach_ssh_terminal(&reconnected.connection_key, &remote_id, 80, 24)
        .unwrap();
    let reattached_remote_rx = core
        .subscribe_terminal_remote_events(reattached.id)
        .unwrap();
    let mut saw_needs_input = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(ev) = reattached_remote_rx.recv_timeout(Duration::from_millis(50))
            && ev
                == oxide_core::RemoteTerminalEvent::Status(Some(
                    oxide_core::RemoteTerminalStatus::NeedsInput,
                ))
        {
            saw_needs_input = true;
            break;
        }
    }
    assert!(
        saw_needs_input,
        "expected offline OSC 7501 NeedsInput status to be replayed on reattach"
    );

    core.close_terminal(reattached.id).unwrap();
}

#[test]
fn core_rejects_corrupted_staged_oxide_remote_before_sftp_upload() {
    let cfg = TestSshServerConfig::new("alice")
        .with_password("pw")
        .with_uname("Linux x86_64");
    let server = TestSshServer::start(cfg);

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let staged_dir = home
        .path()
        .join("remote")
        .join(env!("CARGO_PKG_VERSION"))
        .join("linux-x86_64");
    std::fs::create_dir_all(&staged_dir).unwrap();
    std::fs::write(staged_dir.join("oxide-remote"), b"corrupted-binary").unwrap();
    std::fs::write(staged_dir.join("oxide-remote.minisig"), b"bad-sig").unwrap();
    std::fs::write(
        staged_dir.join("oxide-remote.sha256"),
        b"0000000000000000000000000000000000000000000000000000000000000000",
    )
    .unwrap();

    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    save_host(&core, "bad-bin", server.port(), true);

    // Trust host key first, then expect signature/hash refusal on second connect.
    let target = SshHostTarget::Oxide("bad-bin".to_owned());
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

    let err = core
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
        .unwrap_err();
    assert!(
        err.to_string().contains("SHA-256") || err.to_string().contains("signature"),
        "unexpected error: {err}"
    );
    assert!(
        server
            .sftp_file_bytes("/home/test/.oxide/remote/oxide-remote")
            .is_none(),
        "corrupted binary must never be uploaded over SFTP"
    );
}

#[test]
fn core_falls_back_to_pure_sshv2_when_disabled_or_unsupported_os() {
    let server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_uname("Windows_NT x86_64"),
    );

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    // 1. Unsupported remote OS -> DirectFallback
    save_host(&core, "win-box", server.port(), true);
    let win_info = connect_trusting_host(&core, "win-box");
    assert!(matches!(
        win_info.transport_mode,
        SshTransportMode::DirectFallback { .. }
    ));
    let win_term = core
        .open_ssh_terminal_in_cwd(&win_info.connection_key, 80, 24, None)
        .unwrap();
    assert!(win_term.remote_session_id.is_none());
    let rx = core.subscribe_terminal(win_term.id).unwrap();
    core.write_terminal(win_term.id, b"\x1b[>1u").unwrap();
    wait_for_bytes(&rx, b"\x1b[>1u", Duration::from_secs(5));

    // 2. Persistent sessions disabled -> DirectFallback
    save_host(&core, "no-persist", server.port(), false);
    let disabled_info = connect_trusting_host(&core, "no-persist");
    assert!(matches!(
        disabled_info.transport_mode,
        SshTransportMode::DirectFallback { .. }
    ));
}

const TEST_REMOTE_PUBKEY: &str = "RWT1eSZ9iUVynhdPXaiIyltoK7NQYSFhuc/gNSxODbYkpS+SxYiGeNJq";
const TEST_REMOTE_PAYLOAD: &[u8] = b"#!/bin/sh\necho oxide-remote 1.0.6-test\n";
const TEST_REMOTE_SHA256: &str = "b4e90f0d61eb1d2666ac1929cb04f53dbafdddd10f8bfb7f3d5d93a81607a95a";
const TEST_REMOTE_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVUMWVTWjlpVVZ5bmpBemdxQm5ob0hzZGtDTWV5NnB0bnpmNTFBRE50cXVqRmkrYWsyYWVXVU1SOFNaMnIvZ05NYXNOUHJNYjZRN0hLU0FGU0ltd0VmeUdFRVZaa3dERHdRPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3NjA4MDYzCWZpbGU6b3hpZGUtcmVtb3RlLWxpbnV4LXg4Nl82NAl2ZXJzaW9uOjEuMC42LXRlc3QKaFRmMGZEelU1U0hWMTc0RUJUVlNQSlZSZzJFa1I4K25qZ0txZTJtZlMrSEFKSHZnUXh0NHpRcUc1VlllTjVidERGenRmZDZQRW85cjZ2eWRKNEgrRGc9PQo=";
const TEST_REMOTE_VERSION: &str = "1.0.6-test";

fn spawn_test_http_server(
    routes: Vec<(&'static str, Vec<u8>)>,
) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for _ in 0..routes.len() {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            if let Some((_, body)) = routes.iter().find(|(route, _)| *route == path) {
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(body).unwrap();
            } else {
                stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            }
        }
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn core_downloads_verifies_caches_and_uploads_oxide_remote_on_cache_miss() {
    let daemon = Arc::new(oxide_remote::daemon::RemoteDaemon::new());
    let daemon_stdio = Arc::clone(&daemon);
    let cfg = TestSshServerConfig::new("alice")
        .with_password("pw")
        .with_uname("Linux x86_64")
        .with_in_process_remote_stdio(Arc::new(move |stream| {
            let reader = stream.try_clone().unwrap();
            oxide_core::diag::best_effort(
                "serve test oxide-remote io",
                daemon_stdio.handle_io(reader, stream),
            );
        }));
    let server = TestSshServer::start(cfg);

    let (base_url, http_handle) = spawn_test_http_server(vec![
        ("/oxide-remote-linux-x86_64", TEST_REMOTE_PAYLOAD.to_vec()),
        (
            "/oxide-remote-linux-x86_64.minisig",
            TEST_REMOTE_SIG.as_bytes().to_vec(),
        ),
        (
            "/oxide-remote-linux-x86_64.sha256",
            format!("{TEST_REMOTE_SHA256}\n").into_bytes(),
        ),
    ]);

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    core.set_remote_daemon_release_override(
        Some(base_url),
        Some(TEST_REMOTE_PUBKEY.to_owned()),
        Some(TEST_REMOTE_VERSION.to_owned()),
    );

    save_host(&core, "dl-box", server.port(), true);
    let info = connect_trusting_host(&core, "dl-box");
    assert_eq!(info.transport_mode, SshTransportMode::Persistent);

    let cached_dir = home
        .path()
        .join("remote")
        .join(TEST_REMOTE_VERSION)
        .join("linux-x86_64");
    assert_eq!(
        std::fs::read(cached_dir.join("oxide-remote")).unwrap(),
        TEST_REMOTE_PAYLOAD
    );
    assert!(cached_dir.join("oxide-remote.minisig").is_file());
    assert!(cached_dir.join("oxide-remote.sha256").is_file());
    assert_eq!(
        server
            .sftp_file_bytes("/home/test/.oxide/remote/oxide-remote")
            .as_deref(),
        Some(TEST_REMOTE_PAYLOAD)
    );
    http_handle.join().unwrap();
}

#[test]
fn core_falls_back_to_direct_when_remote_daemon_download_fails_verification() {
    let cfg = TestSshServerConfig::new("alice")
        .with_password("pw")
        .with_uname("Linux x86_64");
    let server = TestSshServer::start(cfg);

    let (base_url, http_handle) = spawn_test_http_server(vec![
        ("/oxide-remote-linux-x86_64", b"tampered-binary".to_vec()),
        (
            "/oxide-remote-linux-x86_64.minisig",
            TEST_REMOTE_SIG.as_bytes().to_vec(),
        ),
        (
            "/oxide-remote-linux-x86_64.sha256",
            format!("{TEST_REMOTE_SHA256}\n").into_bytes(),
        ),
    ]);

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    core.set_remote_daemon_release_override(
        Some(base_url),
        Some(TEST_REMOTE_PUBKEY.to_owned()),
        Some(TEST_REMOTE_VERSION.to_owned()),
    );

    save_host(&core, "bad-dl", server.port(), true);
    let info = connect_trusting_host(&core, "bad-dl");
    assert!(matches!(
        info.transport_mode,
        SshTransportMode::DirectFallback { .. }
    ));

    let cached_bin = home
        .path()
        .join("remote")
        .join(TEST_REMOTE_VERSION)
        .join("linux-x86_64")
        .join("oxide-remote");
    assert!(!cached_bin.exists(), "tampered download must not be cached");
    assert!(
        server
            .sftp_file_bytes("/home/test/.oxide/remote/oxide-remote")
            .is_none(),
        "tampered download must never be uploaded over SFTP"
    );
    http_handle.join().unwrap();
}

#[test]
fn core_shutdown_detaches_persistent_sessions_and_close_remote_ssh_session_terminates_them() {
    let daemon = Arc::new(oxide_remote::daemon::RemoteDaemon::new());
    let daemon_stdio = Arc::clone(&daemon);
    let cfg = TestSshServerConfig::new("alice")
        .with_password("pw")
        .with_uname("Linux x86_64")
        .with_in_process_remote_stdio(Arc::new(move |stream| {
            let reader = stream.try_clone().unwrap();
            oxide_core::diag::best_effort(
                "serve test oxide-remote io",
                daemon_stdio.handle_io(reader, stream),
            );
        }));
    let server = TestSshServer::start(cfg);
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let secrets = Arc::new(MemorySecretsSystem::default());

    let core1 = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core1.set_system(Arc::clone(&secrets) as Arc<dyn System>);
    save_host(&core1, "detach-box", server.port(), true);
    let info = connect_trusting_host(&core1, "detach-box");
    assert_eq!(info.transport_mode, SshTransportMode::Persistent);
    let term = core1
        .open_ssh_terminal_in_cwd(&info.connection_key, 80, 24, None)
        .unwrap();
    let remote_id = term.remote_session_id.expect("remote session id");

    // Shutting down Core must detach persistent sessions rather than closing/killing them.
    core1.shutdown();
    std::thread::sleep(Duration::from_millis(100));

    let core2 = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core2.set_system(secrets);
    let info2 = connect_trusting_host(&core2, "detach-box");
    let sessions = core2
        .list_remote_ssh_sessions(&info2.connection_key)
        .unwrap();
    assert!(
        sessions
            .iter()
            .any(|s| s.session_id == remote_id && s.alive),
        "Core::shutdown() must leave persistent oxide-remote sessions alive"
    );

    // Explicit close_remote_ssh_session terminates the remote PTY on oxide-remote.
    core2
        .close_remote_ssh_session(&info2.connection_key, &remote_id)
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let remaining = core2
        .list_remote_ssh_sessions(&info2.connection_key)
        .unwrap();
    assert!(
        !remaining.iter().any(|s| s.session_id == remote_id),
        "close_remote_ssh_session must terminate the remote PTY"
    );
}
