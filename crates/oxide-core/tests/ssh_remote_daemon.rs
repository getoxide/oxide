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
        .open_ssh_terminal(&info.connection_key, 80, 24)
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
        .open_ssh_terminal(&win_info.connection_key, 80, 24)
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
