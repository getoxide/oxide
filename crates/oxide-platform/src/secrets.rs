//! OS-native credential store contract (ADR-0016, ADR-0034).
//!
//! - **macOS**: Keychain Services (`security-framework` generic password items).
//! - **Windows**: Windows Credential Manager (`CredWriteW` / `CredReadW` / `CredDeleteW`).
//! - **Linux**: Secret Service D-Bus (`org.freedesktop.secrets`). Refuses to save or load secrets
//!   when no unlocked Secret Service keyring is available—never falls back to plaintext.

use std::fmt;

/// Why reading, writing, or deleting a secret in the OS credential store failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretError {
    /// An argument was empty or contained a NUL byte.
    InvalidInput(String),
    /// No unlocked OS credential store is available (for example on Linux without a running
    /// Secret Service daemon or with a locked keyring).
    Unavailable(String),
    /// The OS credential store returned an unexpected error.
    Failed(String),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) | Self::Unavailable(msg) | Self::Failed(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl std::error::Error for SecretError {}

fn validate_key(service: &str, account: &str) -> Result<(), SecretError> {
    if service.is_empty() || service.contains('\0') {
        return Err(SecretError::InvalidInput(
            "Credential service name must be non-empty and contain no NUL bytes.".to_owned(),
        ));
    }
    if account.is_empty() || account.contains('\0') {
        return Err(SecretError::InvalidInput(
            "Credential account name must be non-empty and contain no NUL bytes.".to_owned(),
        ));
    }
    Ok(())
}

/// Stores or overwrites `secret` in the OS credential store under `(service, account)`.
pub fn store(service: &str, account: &str, secret: &str) -> Result<(), SecretError> {
    validate_key(service, account)?;
    if secret.contains('\0') {
        return Err(SecretError::InvalidInput(
            "Secret must not contain NUL bytes.".to_owned(),
        ));
    }
    crate::imp::secrets::store(service, account, secret)
}

/// Loads the secret for `(service, account)` from the OS credential store, or `None` if absent.
pub fn load(service: &str, account: &str) -> Result<Option<String>, SecretError> {
    validate_key(service, account)?;
    crate::imp::secrets::load(service, account)
}

/// Deletes any stored secret for `(service, account)` from the OS credential store. Succeeds
/// when no entry exists.
pub fn delete(service: &str, account: &str) -> Result<(), SecretError> {
    validate_key(service, account)?;
    crate::imp::secrets::delete(service, account)
}
