//! Shared with the other Unix implementation, except for copying.

use std::fs;
use std::io;
use std::path::Path;

pub use crate::posix::fs::*;

/// Copies contents and permissions. Linux keeps a lock (`chattr +i`) out of a copy by itself.
pub fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to).map(drop)
}
