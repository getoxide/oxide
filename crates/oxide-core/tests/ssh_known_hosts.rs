#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use base64::Engine as _;
use oxide_core::{Core, HostKeyVerification};
use tempfile::tempdir;

#[test]
fn known_hosts_unknown_trust_mismatch_and_ssh_dir_untouched() {
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let ssh_dir = user_home.path().join(".ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let user_known_hosts = ssh_dir.join("known_hosts");
    std::fs::write(&user_known_hosts, "example.com ssh-ed25519 AAAAuser\n").unwrap();

    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    let key_a = b"fake-ed25519-key-material-a";
    let key_b = b"fake-ed25519-key-material-b";

    // 1. Unknown host returns Unknown with SHA-256 fingerprint.
    let first = core
        .check_ssh_host_key("127.0.0.1", 2222, "ssh-ed25519", key_a)
        .unwrap();
    let (algorithm, key_base64, fp_a) = match first {
        HostKeyVerification::Unknown {
            host,
            port,
            algorithm,
            fingerprint_sha256,
            key_base64,
        } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(port, 2222);
            assert_eq!(algorithm, "ssh-ed25519");
            assert!(fingerprint_sha256.starts_with("SHA256:"));
            assert_eq!(
                key_base64,
                base64::engine::general_purpose::STANDARD.encode(key_a)
            );
            (algorithm, key_base64, fingerprint_sha256)
        }
        other => panic!("expected Unknown, got {other:?}"),
    };

    // 2. Trusting persists in Oxide's private known_hosts without touching ~/.ssh/known_hosts.
    core.trust_ssh_host_key("127.0.0.1", 2222, &algorithm, &key_base64)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&user_known_hosts).unwrap(),
        "example.com ssh-ed25519 AAAAuser\n"
    );
    let oxide_known_hosts = home.path().join("known_hosts");
    assert!(oxide_known_hosts.is_file());
    if cfg!(unix) {
        assert_eq!(support::mode(&oxide_known_hosts), 0o600);
    }

    // 3. Re-checking same key returns Trusted.
    let second = core
        .check_ssh_host_key("127.0.0.1", 2222, "ssh-ed25519", key_a)
        .unwrap();
    assert_eq!(second, HostKeyVerification::Trusted);

    // 4. Checking different key returns Mismatch with expected and actual fingerprints.
    let mismatch = core
        .check_ssh_host_key("127.0.0.1", 2222, "ssh-ed25519", key_b)
        .unwrap();
    match mismatch {
        HostKeyVerification::Mismatch {
            host,
            port,
            algorithm,
            expected_fingerprint,
            actual_fingerprint,
        } => {
            assert_eq!(host, "127.0.0.1");
            assert_eq!(port, 2222);
            assert_eq!(algorithm, "ssh-ed25519");
            assert_eq!(expected_fingerprint, fp_a);
            assert_ne!(actual_fingerprint, fp_a);
            assert!(actual_fingerprint.starts_with("SHA256:"));
        }
        other => panic!("expected Mismatch, got {other:?}"),
    }
}

#[test]
fn checks_user_ssh_known_hosts_readonly_for_trust_and_mismatch() {
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let ssh_dir = user_home.path().join(".ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    let user_known_hosts = ssh_dir.join("known_hosts");

    let key_a = b"user-ssh-ed25519-key-a";
    let key_b = b"user-ssh-ed25519-key-b";
    let key_a_b64 = base64::engine::general_purpose::STANDARD.encode(key_a);
    let key_b_b64 = base64::engine::general_purpose::STANDARD.encode(key_b);
    let initial_contents = format!("user-host.example ssh-ed25519 {key_a_b64}\n");
    std::fs::write(&user_known_hosts, &initial_contents).unwrap();

    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();

    // 1. Key present only in ~/.ssh/known_hosts is Trusted.
    assert_eq!(
        core.check_ssh_host_key("user-host.example", 22, "ssh-ed25519", key_a)
            .unwrap(),
        HostKeyVerification::Trusted
    );

    // 2. Different key for a host in ~/.ssh/known_hosts returns Mismatch.
    assert!(matches!(
        core.check_ssh_host_key("user-host.example", 22, "ssh-ed25519", key_b)
            .unwrap(),
        HostKeyVerification::Mismatch { .. }
    ));

    // 3. If Oxide's known_hosts trusts key_b while ~/.ssh/known_hosts has key_a, checking key_b
    //    still returns Mismatch because ~/.ssh/known_hosts mismatches.
    core.trust_ssh_host_key("user-host.example", 22, "ssh-ed25519", &key_b_b64)
        .unwrap();
    assert!(matches!(
        core.check_ssh_host_key("user-host.example", 22, "ssh-ed25519", key_b)
            .unwrap(),
        HostKeyVerification::Mismatch { .. }
    ));

    // 4. ~/.ssh/known_hosts was never modified.
    assert_eq!(
        std::fs::read_to_string(&user_known_hosts).unwrap(),
        initial_contents
    );
}
