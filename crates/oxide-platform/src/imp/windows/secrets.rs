use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt as _;

use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};

use crate::secrets::SecretError;

fn to_wide_nul(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn target_name(service: &str, account: &str) -> Vec<u16> {
    to_wide_nul(&format!("{service}:{account}"))
}

pub fn store(service: &str, account: &str, secret: &str) -> Result<(), SecretError> {
    let mut target = target_name(service, account);
    let mut user = to_wide_nul(account);
    let mut blob = secret.as_bytes().to_vec();
    let blob_size = u32::try_from(blob.len()).map_err(|_| {
        SecretError::InvalidInput("Secret is too large for Credential Manager.".to_owned())
    })?;
    let credential = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: std::ptr::null_mut(),
        LastWritten: FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        },
        CredentialBlobSize: blob_size,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: user.as_mut_ptr(),
    };
    // SAFETY: `target`, `user`, and `blob` remain valid and pinned in place for the duration of
    // the synchronous `CredWriteW` call, and `CredentialBlobSize` equals `blob.len()`.
    let ok = unsafe { CredWriteW(&credential, 0) };
    if ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last-error slot.
        let code = unsafe { GetLastError() };
        return Err(SecretError::Failed(format!(
            "Windows Credential Manager write failed (error {code})."
        )));
    }
    Ok(())
}

pub fn load(service: &str, account: &str) -> Result<Option<String>, SecretError> {
    let target = target_name(service, account);
    let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `target` is NUL-terminated UTF-16 and `cred_ptr` receives a Credential Manager buffer.
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
    if ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last-error slot.
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(None);
        }
        return Err(SecretError::Failed(format!(
            "Windows Credential Manager read failed (error {code})."
        )));
    }
    if cred_ptr.is_null() {
        return Ok(None);
    }
    // SAFETY: `CredReadW` succeeded and returned a non-null `CREDENTIALW` pointer whose
    // `CredentialBlob` is valid for `CredentialBlobSize` bytes until `CredFree` is called.
    let bytes = unsafe {
        let cred = &*cred_ptr;
        let slice = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
        };
        let owned = slice.to_vec();
        CredFree(cred_ptr.cast());
        owned
    };
    String::from_utf8(bytes).map(Some).map_err(|error| {
        SecretError::Failed(format!(
            "Windows Credential Manager secret is not UTF-8: {error}"
        ))
    })
}

pub fn delete(service: &str, account: &str) -> Result<(), SecretError> {
    let target = target_name(service, account);
    // SAFETY: `target` is NUL-terminated UTF-16.
    let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        // SAFETY: `GetLastError` reads the calling thread's last-error slot.
        let code = unsafe { GetLastError() };
        if code == ERROR_NOT_FOUND {
            return Ok(());
        }
        return Err(SecretError::Failed(format!(
            "Windows Credential Manager delete failed (error {code})."
        )));
    }
    Ok(())
}
