//! Contract tests for `oxide_platform::secrets`: they run unchanged on macOS, Linux and Windows
//! (ADR-0019, ADR-0031).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a failed unwrap or expect is a test failure"
)]

use oxide_platform::secrets::{SecretError, delete, load, store};

const TEST_SERVICE: &str = "oxide.test.secrets";

#[test]
fn invalid_inputs_are_rejected_without_touching_keyring() {
    assert!(matches!(
        store("", "acct", "pw"),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        store(TEST_SERVICE, "", "pw"),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        store("bad\0svc", "acct", "pw"),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        store(TEST_SERVICE, "bad\0acct", "pw"),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        store(TEST_SERVICE, "acct", "bad\0pw"),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        load("", "acct"),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        load(TEST_SERVICE, ""),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        delete("", "acct"),
        Err(SecretError::InvalidInput(_))
    ));
    assert!(matches!(
        delete(TEST_SERVICE, ""),
        Err(SecretError::InvalidInput(_))
    ));
}

#[test]
fn store_load_overwrite_and_delete_round_trip_or_fail_explicitly_when_unavailable() {
    let account = format!("contract-test-{}", std::process::id());
    match store(TEST_SERVICE, &account, "first-secret") {
        Ok(()) => {
            assert_eq!(
                load(TEST_SERVICE, &account).expect("load stored secret"),
                Some("first-secret".to_owned())
            );
            store(TEST_SERVICE, &account, "second-secret").expect("overwrite secret");
            assert_eq!(
                load(TEST_SERVICE, &account).expect("load overwritten secret"),
                Some("second-secret".to_owned())
            );
            delete(TEST_SERVICE, &account).expect("delete secret");
            assert_eq!(
                load(TEST_SERVICE, &account).expect("load after delete"),
                None
            );
            delete(TEST_SERVICE, &account).expect("idempotent delete");
        }
        Err(SecretError::Unavailable(reason)) => {
            assert!(
                !reason.trim().is_empty(),
                "unavailable error must explain why no keyring is available"
            );
            assert!(matches!(
                load(TEST_SERVICE, &account),
                Err(SecretError::Unavailable(_))
            ));
            assert!(matches!(
                delete(TEST_SERVICE, &account),
                Err(SecretError::Unavailable(_))
            ));
        }
        Err(other) => panic!("unexpected secret store error: {other}"),
    }
}
