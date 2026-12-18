use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};

use crate::secrets::SecretError;

const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
const ERR_SEC_INTERACTION_NOT_ALLOWED: i32 = -25308;

pub fn store(service: &str, account: &str, secret: &str) -> Result<(), SecretError> {
    set_generic_password(service, account, secret.as_bytes()).map_err(map_error)
}

pub fn load(service: &str, account: &str) -> Result<Option<String>, SecretError> {
    match get_generic_password(service, account) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|error| SecretError::Failed(format!("Keychain secret is not UTF-8: {error}"))),
        Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(map_error(error)),
    }
}

pub fn delete(service: &str, account: &str) -> Result<(), SecretError> {
    match delete_generic_password(service, account) {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
        Err(error) => Err(map_error(error)),
    }
}

fn map_error(error: security_framework::base::Error) -> SecretError {
    if error.code() == ERR_SEC_INTERACTION_NOT_ALLOWED {
        SecretError::Unavailable(format!("macOS Keychain is locked or unavailable: {error}"))
    } else {
        SecretError::Failed(format!("macOS Keychain error: {error}"))
    }
}
