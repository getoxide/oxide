//! Files private to the user, and reads that cannot hang, on Windows. Windows keeps the profile
//! ACLs, so nothing is tightened.

use crate::fs::TrashLocation;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
    SHFILEOPSTRUCTW, SHFileOperationW,
};

/// Creates `home` (and missing parents). Windows keeps the profile ACLs.
pub fn prepare_private_home(home: &Path) -> io::Result<()> {
    create_private_dir_all(home)
}

/// Creates `dir` and its missing parents.
pub fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// Windows keeps the profile ACLs: nothing to change.
pub fn restrict_dir_to_owner(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// Windows runs a file by its extension: nothing to change.
pub fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Creates (or truncates) `path` for writing.
pub fn create_private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

/// Creates `path` for writing and fails if it exists.
pub fn create_new_private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Opens `path` for reading. Windows has no FIFOs to hang on; the caller checks that it is a
/// regular file.
pub fn open_nonblocking(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().read(true).open(path)
}

/// Recycles through `SHFileOperationW` with `FOF_ALLOWUNDO`. The Recycle Bin does not report where
/// the item went, so there is no location to restore from (ADR-0031). `FOF_WANTNUKEWARNING` makes
/// the system ask before it deletes an item that cannot be recycled (a network share, an item too
/// large for the Recycle Bin); declining leaves the item in place and returns an error.
pub fn move_to_trash(path: &Path) -> io::Result<Option<TrashLocation>> {
    let text = path.to_string_lossy();
    // The shell API does not take verbatim `\\?\` paths.
    let plain = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = text.strip_prefix(r"\\?\") {
        local.to_string()
    } else {
        text.into_owned()
    };
    // A list of paths, each ended by a NUL, the list ended by another NUL.
    let mut from: Vec<u16> = OsStr::new(&plain).encode_wide().collect();
    if from.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The path holds a NUL.",
        ));
    }
    from.extend([0, 0]);
    let flags =
        FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING;
    let mut operation = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: u16::try_from(flags).unwrap_or_default(),
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `operation` is a valid, initialised struct for the call; `pFrom` points into `from`,
    // a double-NUL-terminated UTF-16 list that outlives the call; the other pointers are null,
    // which the API accepts for a delete without a progress title or name mappings.
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code != 0 {
        return Err(io::Error::other(format!(
            "The Recycle Bin refused the item (error {code:#x})."
        )));
    }
    if operation.fAnyOperationsAborted != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Moving the item to the Recycle Bin was cancelled.",
        ));
    }
    Ok(None)
}
