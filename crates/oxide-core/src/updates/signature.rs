//! Verifies an update package against the compiled-in minisign public key and the metadata the
//! signature binds it to: the version and the artifact (ADR-0016, ADR-0021).

use super::is_newer;
use minisign_verify::{PublicKey, Signature};

pub(crate) const UPDATE_PUBKEY_LINE: &str =
    "RWQ9lYtChIkqaRBQp5Uwv2hUe1hC5/PfKHXb7o4FYMkKtqfhW9KnZpvN";

/// Verifies `payload` against `signature_text` using Oxide's compiled-in minisign public key,
/// binding the signed trusted comment to `expected_version`, `current_version` (no downgrade/replay),
/// and `platform_key`.
pub fn verify_update_signature(
    payload: &[u8],
    signature_text: &str,
    current_version: &str,
    expected_version: &str,
    platform_key: &str,
) -> Result<(), String> {
    verify_with_key(
        payload,
        signature_text,
        UPDATE_PUBKEY_LINE,
        current_version,
        expected_version,
        platform_key,
    )
}

fn parse_trusted_comment(comment: &str) -> Result<(&str, &str), String> {
    let mut file = None;
    let mut version = None;
    for part in comment.split('\t') {
        let Some((key, value)) = part.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("update signature has empty {key} metadata"));
        }
        if key == "file" {
            if file.is_some() {
                return Err("update signature has duplicate file metadata".to_string());
            }
            file = Some(value);
        } else if key == "version" {
            if version.is_some() {
                return Err("update signature has duplicate version metadata".to_string());
            }
            version = Some(value);
        }
    }
    let file = file.ok_or_else(|| "update signature is missing file metadata".to_string())?;
    let version =
        version.ok_or_else(|| "update signature is missing version metadata".to_string())?;
    Ok((file, version))
}

fn matches_platform_artifact(platform_key: &str, expected_version: &str, file_name: &str) -> bool {
    match platform_key {
        "darwin-aarch64" => {
            file_name == "Oxide.app.tar.gz"
                || file_name == format!("Oxide_{expected_version}_aarch64.app.tar.gz")
        }
        "darwin-x86_64" => {
            file_name == "Oxide-x64.app.tar.gz"
                || file_name == format!("Oxide_{expected_version}_x64.app.tar.gz")
        }
        "windows-x86_64" => {
            file_name == "Oxide-x64.exe"
                || file_name == format!("Oxide_{expected_version}_x64-setup.exe")
        }
        "windows-aarch64" => {
            file_name == "Oxide-arm64.exe"
                || file_name == format!("Oxide_{expected_version}_arm64-setup.exe")
        }
        "linux-x86_64" => {
            file_name == "Oxide-x64.AppImage"
                || file_name == format!("Oxide_{expected_version}_amd64.AppImage")
        }
        "linux-aarch64" => {
            file_name == "Oxide-arm64.AppImage"
                || file_name == format!("Oxide_{expected_version}_arm64.AppImage")
                || file_name == format!("Oxide_{expected_version}_aarch64.AppImage")
        }
        _ => false,
    }
}

pub(super) fn verify_with_key(
    payload: &[u8],
    signature_text: &str,
    pubkey_b64: &str,
    current_version: &str,
    expected_version: &str,
    platform_key: &str,
) -> Result<(), String> {
    use base64::Engine as _;

    let key = PublicKey::from_base64(pubkey_b64)
        .map_err(|err| format!("invalid update public key: {err}"))?;
    let trimmed = signature_text.trim();
    let decoded_sig;
    let raw_sig = if trimmed.starts_with("untrusted comment:") {
        trimmed
    } else {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .map_err(|err| format!("invalid update signature: {err}"))?;
        decoded_sig =
            String::from_utf8(bytes).map_err(|err| format!("invalid update signature: {err}"))?;
        &decoded_sig
    };
    let sig =
        Signature::decode(raw_sig).map_err(|err| format!("invalid update signature: {err}"))?;
    key.verify(payload, &sig, false)
        .map_err(|err| format!("update signature verification failed: {err}"))?;

    let (signed_file, signed_version) = parse_trusted_comment(sig.trusted_comment())?;
    if signed_version != expected_version {
        return Err(format!(
            "update signature version {signed_version} does not match manifest version {expected_version}"
        ));
    }
    if !is_newer(current_version, signed_version) {
        return Err(format!(
            "update signature version {signed_version} is not newer than {current_version}"
        ));
    }
    if !matches_platform_artifact(platform_key, expected_version, signed_file) {
        return Err(format!(
            "update signature artifact {signed_file} does not match platform {platform_key}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_minisign_signature() {
        let err = verify_update_signature(
            b"payload",
            "invalid signature",
            "1.0.0",
            "1.0.1",
            "linux-x86_64",
        )
        .expect_err("must reject invalid signature");
        assert!(err.contains("signature"));
    }

    #[test]
    fn verifies_node_signed_base64_minisign_signature() {
        // Generated by `tools/ci/minisign.mjs` (`generateMinisignKeypair` + `signUpdaterPackage`).
        // Trusted comment: timestamp:1733184000\tfile:Oxide-x64.exe\tversion:1.0.2
        let pubkey_line = "RWSxY/hFKYH0F5yEfouUAePjneTeEbluK/j5xBnlYSFpF2SWF4zHISlG";
        let sig_b64 = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTeFkvaEZLWUgwRnc0cHFoN2o2ZjYvZXJxWjlBN3lrTUNqU2RLYTAvcTd1a2hmNjhzZ1lkUU1UUVd6SHp6dGVrSGNvUGhtL3ZBbXBPN0o1RzcwVW9HTSs1NU0xKzJjOUE4PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUteDY0LmV4ZQl2ZXJzaW9uOjEuMC4yCjFKb1dSRktwVXZCWmJMdmVTZHAzVWJKVXlBUm9rbkRTbzdJNVZyN3lZRXdDT0FRQlkrbnBidVUyMHJkRTZhdmRqVFNXcjY1c3JwRXE3K2VhY001VUFBPT0K";
        let payload = b"oxide updater roundtrip payload\n";

        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.1",
            "1.0.2",
            "windows-x86_64",
        )
        .expect("Node-signed base64 minisign signature must verify");
        verify_with_key(
            b"tampered payload\n",
            sig_b64,
            pubkey_line,
            "1.0.1",
            "1.0.2",
            "windows-x86_64",
        )
        .expect_err("tampered payload must be rejected");
        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.1",
            "2.0.0",
            "windows-x86_64",
        )
        .expect_err("manifest/signature version mismatch must be rejected");
        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.2",
            "1.0.2",
            "windows-x86_64",
        )
        .expect_err("same-version replay must be rejected");
        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.3",
            "1.0.2",
            "windows-x86_64",
        )
        .expect_err("downgrade must be rejected");
        for wrong_platform in ["linux-x86_64", "windows-aarch64", "darwin-aarch64"] {
            verify_with_key(
                payload,
                sig_b64,
                pubkey_line,
                "1.0.1",
                "1.0.2",
                wrong_platform,
            )
            .expect_err("platform artifact mismatch must be rejected");
        }
    }

    #[test]
    fn parses_trusted_comment_and_rejects_malformed_metadata() {
        assert_eq!(
            parse_trusted_comment("timestamp:1733184000\tfile:Oxide-x64.exe\tversion:1.0.2")
                .unwrap(),
            ("Oxide-x64.exe", "1.0.2")
        );
        assert!(parse_trusted_comment("timestamp:1733184000\tversion:1.0.2").is_err());
        assert!(parse_trusted_comment("timestamp:1733184000\tfile:Oxide-x64.exe").is_err());
        assert!(parse_trusted_comment("file:\tversion:1.0.2").is_err());
        assert!(parse_trusted_comment("file:a\tfile:b\tversion:1.0.2").is_err());
        assert!(parse_trusted_comment("file:a\tversion:1.0.2\tversion:1.0.3").is_err());
    }

    #[test]
    fn matches_shipped_platform_artifacts_and_rejects_swaps() {
        assert!(matches_platform_artifact(
            "darwin-aarch64",
            "1.2.3",
            "Oxide.app.tar.gz"
        ));
        assert!(matches_platform_artifact(
            "windows-x86_64",
            "1.2.3",
            "Oxide_1.2.3_x64-setup.exe"
        ));
        assert!(matches_platform_artifact(
            "windows-aarch64",
            "1.2.3",
            "Oxide_1.2.3_arm64-setup.exe"
        ));
        assert!(matches_platform_artifact(
            "linux-x86_64",
            "1.2.3",
            "Oxide_1.2.3_amd64.AppImage"
        ));
        assert!(matches_platform_artifact(
            "linux-aarch64",
            "1.2.3",
            "Oxide_1.2.3_arm64.AppImage"
        ));
        assert!(!matches_platform_artifact(
            "linux-x86_64",
            "1.2.3",
            "Oxide_1.2.3_arm64.AppImage"
        ));
        assert!(!matches_platform_artifact(
            "windows-x86_64",
            "1.2.3",
            "Oxide.app.tar.gz"
        ));
    }
}
