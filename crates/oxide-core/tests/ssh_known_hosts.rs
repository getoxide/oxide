#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use std::path::PathBuf;

use base64::Engine as _;
use oxide_core::{
    Core, SshAuthMode, SshConnectOptions, SshConnectOutcome, SshHostDraft, SshHostTarget,
    SshTrustedHostKey,
};
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
use support::ssh_server::{TestSshServer, TestSshServerConfig};
use tempfile::{TempDir, tempdir};

/// A Core with one saved host, the server behind it, and the user's own `~/.ssh/known_hosts`.
struct Fixture {
    server: TestSshServer,
    core: Core,
    target: SshHostTarget,
    home: TempDir,
    user_known_hosts: PathBuf,
    _user_home: TempDir,
}

fn fixture() -> Fixture {
    let client_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let server = TestSshServer::start(
        TestSshServerConfig::new("alice").with_pubkey(client_key.public_key().clone()),
    );
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let ssh_dir = user_home.path().join(".ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let key_path = ssh_dir.join("id_test");
    client_key
        .write_openssh_file(&key_path, LineEnding::LF)
        .unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "box".to_owned(),
            address: "127.0.0.1".to_owned(),
            user: "alice".to_owned(),
            port: server.port().to_string(),
            auth_mode: SshAuthMode::KeyFile,
            key_file: key_path.to_string_lossy().into_owned(),
            ..Default::default()
        },
    )
    .unwrap();
    Fixture {
        server,
        core,
        target: SshHostTarget::Oxide("box".to_owned()),
        home,
        user_known_hosts: ssh_dir.join("known_hosts"),
        _user_home: user_home,
    }
}

impl Fixture {
    fn connect(&self) -> SshConnectOutcome {
        self.core
            .connect_ssh_host(&self.target, SshConnectOptions::default())
            .unwrap()
    }

    /// The server's key as the first connection to it offers it for trust.
    fn unknown_key(&self) -> (SshTrustedHostKey, String) {
        match self.connect() {
            SshConnectOutcome::HostKeyUnknown {
                host,
                port,
                algorithm,
                fingerprint_sha256,
                key_base64,
            } => (
                SshTrustedHostKey {
                    host,
                    port,
                    algorithm,
                    key_base64,
                },
                fingerprint_sha256,
            ),
            other => panic!("expected HostKeyUnknown, got {other:?}"),
        }
    }

    /// The server's line in a `known_hosts` file, with `key` as its key.
    fn known_hosts_line(&self, key: &str) -> String {
        format!("[127.0.0.1]:{} ssh-ed25519 {key}\n", self.server.port())
    }
}

#[test]
fn a_trusted_key_is_kept_in_oxides_own_known_hosts_and_another_key_is_a_mismatch() {
    let f = fixture();
    std::fs::write(&f.user_known_hosts, "example.com ssh-ed25519 AAAAuser\n").unwrap();
    let (key, fingerprint) = f.unknown_key();
    assert_eq!(key.host, "127.0.0.1");
    assert_eq!(key.port, f.server.port());
    assert_eq!(key.algorithm, "ssh-ed25519");
    assert!(fingerprint.starts_with("SHA256:"), "{fingerprint}");

    f.core
        .trust_ssh_host_key(&key.host, key.port, &key.algorithm, &key.key_base64)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&f.user_known_hosts).unwrap(),
        "example.com ssh-ed25519 AAAAuser\n",
        "~/.ssh is read-only for Oxide"
    );
    let oxide_known_hosts = f.home.path().join("known_hosts");
    assert!(oxide_known_hosts.is_file());
    if cfg!(unix) {
        assert_eq!(support::mode(&oxide_known_hosts), 0o600);
    }

    let connected = f.connect();
    let SshConnectOutcome::Connected(info) = connected else {
        panic!("expected Connected, got {connected:?}");
    };
    f.core.disconnect_ssh_host(&info.connection_key).unwrap();

    let other = base64::engine::general_purpose::STANDARD.encode(b"another-key");
    std::fs::write(&oxide_known_hosts, f.known_hosts_line(&other)).unwrap();
    match f.connect() {
        SshConnectOutcome::HostKeyMismatch {
            host,
            port,
            algorithm,
            expected_fingerprint,
            actual_fingerprint,
        } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(port, f.server.port());
            assert_eq!(algorithm, "ssh-ed25519");
            assert_eq!(actual_fingerprint, fingerprint);
            assert_ne!(expected_fingerprint, fingerprint);
            assert!(expected_fingerprint.starts_with("SHA256:"));
        }
        other => panic!("expected HostKeyMismatch, got {other:?}"),
    }
}

#[test]
fn the_users_known_hosts_is_read_for_trust_and_mismatch_and_never_written() {
    let f = fixture();
    let (key, _) = f.unknown_key();

    let trusted = f.known_hosts_line(&key.key_base64);
    std::fs::write(&f.user_known_hosts, &trusted).unwrap();
    let connected = f.connect();
    let SshConnectOutcome::Connected(info) = connected else {
        panic!("expected Connected, got {connected:?}");
    };
    f.core.disconnect_ssh_host(&info.connection_key).unwrap();
    assert_eq!(
        std::fs::read_to_string(&f.user_known_hosts).unwrap(),
        trusted
    );

    // The user's file wins over a key trusted in Oxide.
    let other = base64::engine::general_purpose::STANDARD.encode(b"another-key");
    let changed = f.known_hosts_line(&other);
    std::fs::write(&f.user_known_hosts, &changed).unwrap();
    f.core
        .trust_ssh_host_key(&key.host, key.port, &key.algorithm, &key.key_base64)
        .unwrap();
    let outcome = f.connect();
    assert!(
        matches!(outcome, SshConnectOutcome::HostKeyMismatch { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&f.user_known_hosts).unwrap(),
        changed
    );
}
