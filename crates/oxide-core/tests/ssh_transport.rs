#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oxide_core::{
    Core, LockExt as _, SecretError, SshAuthMode, SshConnectOptions, SshConnectOutcome,
    SshHostDraft, SshHostTarget, SshTrustedHostKey, System,
};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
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

fn save_password_host(core: &Core, alias: &str, port: u16, password: &str) -> String {
    let saved = core
        .save_ssh_host(
            None,
            &SshHostDraft {
                alias: alias.to_owned(),
                address: "127.0.0.1".to_owned(),
                user: "alice".to_owned(),
                port: port.to_string(),
                auth_mode: SshAuthMode::Password,
                password: password.to_owned(),
                ..Default::default()
            },
        )
        .unwrap();
    saved.id
}

#[test]
fn host_key_trust_mismatch_and_password_auth() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("s3cr3t"));
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    save_password_host(&core, "box-pw", server.port(), "s3cr3t");

    // 1. First connect returns HostKeyUnknown.
    let target = SshHostTarget::Oxide("box-pw".to_owned());
    let outcome = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap();
    let (host, port, algorithm, key_base64) = match outcome {
        SshConnectOutcome::HostKeyUnknown {
            host,
            port,
            algorithm,
            fingerprint_sha256,
            key_base64,
        } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(port, server.port());
            assert!(fingerprint_sha256.starts_with("SHA256:"));
            (host, port, algorithm, key_base64)
        }
        other => panic!("expected HostKeyUnknown, got {other:?}"),
    };

    // 2. Trusting host key and connecting succeeds.
    let connected = core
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
        .unwrap();
    let info = match connected {
        SshConnectOutcome::Connected(info) => info,
        other => panic!("expected Connected, got {other:?}"),
    };
    assert_eq!(info.alias, "box-pw");
    assert_eq!(server.auth_count(), 1);

    // 3. Disconnect and connect to a different server with a different host key on the same port?
    // Or update the host's port to a second server? Wait: known_hosts keys by (host, port).
    // If we stop server 1 and start server 2 on a new port? No, if we want mismatch on the same
    // (host, port), we can overwrite the host's key in Oxide's known_hosts or test check_ssh_host_key.
    core.disconnect_ssh_host(&info.connection_key).unwrap();
    core.trust_ssh_host_key("127.0.0.1", server.port(), "ssh-ed25519", "AAAAwrongkey==")
        .unwrap();
    // Remove the first entry by writing only the wrong key to known_hosts to simulate a key change.
    std::fs::write(
        home.path().join("known_hosts"),
        format!("[127.0.0.1]:{} ssh-ed25519 AAAAwrongkey==\n", server.port()),
    )
    .unwrap();
    let mismatch = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap();
    assert!(matches!(
        mismatch,
        SshConnectOutcome::HostKeyMismatch { .. }
    ));
}

#[test]
fn encrypted_key_file_prompts_passphrase_then_connects() {
    let client_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let server = TestSshServer::start(
        TestSshServerConfig::new("alice").with_pubkey(client_key.public_key().clone()),
    );
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let ssh_dir = user_home.path().join(".ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let key_path = ssh_dir.join("id_test_enc");
    let encrypted = client_key.encrypt(&mut rand::rng(), "key-pass").unwrap();
    encrypted
        .write_openssh_file(&key_path, LineEnding::LF)
        .unwrap();

    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "box-key".to_owned(),
            address: "127.0.0.1".to_owned(),
            user: "alice".to_owned(),
            port: server.port().to_string(),
            auth_mode: SshAuthMode::KeyFile,
            key_file: key_path.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap();

    let target = SshHostTarget::Oxide("box-key".to_owned());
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

    // Without passphrase -> PassphraseRequired.
    let need_pass = core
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
        .unwrap();
    assert!(matches!(
        need_pass,
        SshConnectOutcome::PassphraseRequired { .. }
    ));

    // With passphrase -> Connected.
    let connected = core
        .connect_ssh_host(
            &target,
            SshConnectOptions {
                key_passphrase: Some("key-pass".to_owned().into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(connected, SshConnectOutcome::Connected(_)));
}

#[test]
fn multiplexed_terminals_raw_sequences_and_sftp_share_one_connection() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    save_password_host(&core, "mux-host", server.port(), "pw");

    let target = SshHostTarget::Oxide("mux-host".to_owned());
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
    let SshConnectOutcome::Connected(info) = core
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
    else {
        panic!("expected Connected");
    };

    let conns_after_connect = server.connection_count();

    // Calling connect again returns the existing connection without re-authenticating.
    let second_connect = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap();
    assert!(matches!(second_connect, SshConnectOutcome::Connected(_)));
    assert_eq!(server.connection_count(), conns_after_connect);
    assert_eq!(server.auth_count(), 1);

    // Open two multiplexed Terminals on the same host.
    let t1 = core
        .open_ssh_terminal(&info.connection_key, 80, 24)
        .unwrap();
    let t2 = core
        .open_ssh_terminal(&info.connection_key, 100, 30)
        .unwrap();
    assert_eq!(t1.ssh.as_ref().unwrap().alias, "mux-host");
    assert_eq!(t2.ssh.as_ref().unwrap().alias, "mux-host");
    assert_eq!(server.connection_count(), conns_after_connect);
    assert_eq!(server.auth_count(), 1);

    let rx1 = core.subscribe_terminal(t1.id).unwrap();
    let rx2 = core.subscribe_terminal(t2.id).unwrap();

    // Send raw Kitty Keyboard Protocol + OSC 633 + OSC 7501 + OSC 52 + truecolor + alt-screen.
    let raw_payload = b"\x1b[97;5u\x1b]633;A\x07\x1b]7501;ok\x07\x1b]52;c;aGk=\x07\x1b[38;2;255;0;128m\x1b[?1049h";
    core.write_terminal(t1.id, raw_payload).unwrap();
    core.write_terminal(t2.id, b"term2-hello").unwrap();

    let mut out1 = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if let Ok(chunk) = rx1.recv_timeout(Duration::from_millis(100)) {
            out1.extend_from_slice(&chunk);
            if out1.windows(raw_payload.len()).any(|w| w == raw_payload) {
                break;
            }
        }
    }
    assert!(
        out1.windows(raw_payload.len()).any(|w| w == raw_payload),
        "expected raw Kitty/OSC/truecolor/alt-screen sequences untouched, got {out1:?}"
    );

    let mut out2 = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if let Ok(chunk) = rx2.recv_timeout(Duration::from_millis(100)) {
            out2.extend_from_slice(&chunk);
            if out2
                .windows(b"term2-hello".len())
                .any(|w| w == b"term2-hello")
            {
                break;
            }
        }
    }
    assert!(
        out2.windows(b"term2-hello".len())
            .any(|w| w == b"term2-hello")
    );

    // SFTP works over the same multiplexed connection.
    core.with_ssh_sftp(&info.connection_key, |sftp| async move {
        sftp.write("/tmp/hello.txt", b"sftp-ok").await.unwrap();
        let data = sftp.read("/tmp/hello.txt").await.unwrap();
        assert_eq!(data, b"sftp-ok");
        Ok(())
    })
    .unwrap();
    assert_eq!(server.connection_count(), conns_after_connect);
    assert_eq!(server.auth_count(), 1);

    // Resize and close terminals.
    core.resize_terminal(t1.id, 120, 40).unwrap();
    core.close_terminal(t1.id).unwrap();
    core.close_terminal(t2.id).unwrap();
    core.disconnect_ssh_host(&info.connection_key).unwrap();
    assert!(core.connected_ssh_hosts().is_empty());
}

#[test]
fn proxy_jump_connects_through_jump_host() {
    let jump_server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("jump-pw")
            .with_direct_tcpip(true),
    );
    let target_server =
        TestSshServer::start(TestSshServerConfig::new("alice").with_password("target-pw"));

    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    save_password_host(&core, "jump", jump_server.port(), "jump-pw");
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "target".to_owned(),
            address: "127.0.0.1".to_owned(),
            user: "alice".to_owned(),
            port: target_server.port().to_string(),
            auth_mode: SshAuthMode::Password,
            password: "target-pw".to_owned(),
            jump_host: "jump".to_owned(),
            ..Default::default()
        },
    )
    .unwrap();

    // Trust jump host, then trust target host, then connect.
    let jump_target = SshHostTarget::Oxide("jump".to_owned());
    let SshConnectOutcome::HostKeyUnknown {
        host,
        port,
        algorithm,
        key_base64,
        ..
    } = core
        .connect_ssh_host(&jump_target, SshConnectOptions::default())
        .unwrap()
    else {
        panic!("expected HostKeyUnknown for jump");
    };
    core.trust_ssh_host_key(&host, port, &algorithm, &key_base64)
        .unwrap();

    let target = SshHostTarget::Oxide("target".to_owned());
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
        panic!("expected HostKeyUnknown for target");
    };
    core.trust_ssh_host_key(&host, port, &algorithm, &key_base64)
        .unwrap();

    let connected = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap();
    assert!(matches!(connected, SshConnectOutcome::Connected(_)));
    assert_eq!(jump_server.auth_count(), 1);
    assert_eq!(target_server.auth_count(), 1);
}

#[test]
fn ssh_host_target_connection_key_roundtrips_and_tracks_connected_state() {
    assert_eq!(
        SshHostTarget::Oxide("prod".into()).connection_key(),
        "oxide:prod"
    );
    assert_eq!(
        SshHostTarget::Config("bastion".into()).connection_key(),
        "config:bastion"
    );
    assert_eq!(
        SshHostTarget::from_connection_key("oxide:prod"),
        Some(SshHostTarget::Oxide("prod".into()))
    );
    assert_eq!(
        SshHostTarget::from_connection_key("config:bastion"),
        Some(SshHostTarget::Config("bastion".into()))
    );
    assert_eq!(SshHostTarget::from_connection_key("oxide:"), None);
    assert_eq!(SshHostTarget::from_connection_key("unknown:prod"), None);

    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    save_password_host(&core, "prod", server.port(), "pw");

    let target = SshHostTarget::Oxide("prod".into());
    let key = target.connection_key();
    assert!(!core.is_ssh_host_connected(&key));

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
    core.trust_ssh_host_key(&host, port, &algorithm, &key_base64)
        .unwrap();
    let outcome = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap();
    assert!(matches!(outcome, SshConnectOutcome::Connected(_)));
    assert!(core.is_ssh_host_connected(&key));

    core.disconnect_ssh_host(&key).unwrap();
    assert!(!core.is_ssh_host_connected(&key));
}
