//! Shared with the other Unix implementation, except for copying.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

pub use crate::posix::fs::*;

/// Copies contents, permissions, extended attributes and flags, then takes away the flags that
/// would keep the copy from being moved or deleted ("Locked" in Finder).
pub fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    let flags = fs::symlink_metadata(to)?.st_flags();
    let unlocked = flags & !(libc::UF_IMMUTABLE | libc::UF_APPEND);
    if unlocked == flags {
        return Ok(());
    }
    let path = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: `path` is a valid NUL-terminated string that outlives the call, and `chflags` keeps
    // no pointer to it.
    if unsafe { libc::chflags(path.as_ptr(), unlocked) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
