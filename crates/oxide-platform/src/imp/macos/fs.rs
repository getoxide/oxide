//! Shared with the other Unix implementation, plus the Trash through Finder's own call.

pub use crate::posix::fs::*;

use crate::fs::TrashLocation;
use objc2_foundation::{NSFileManager, NSString, NSURL};
use std::io;
use std::path::{Path, PathBuf};

/// Trashes through `-[NSFileManager trashItemAtURL:resultingItemURL:error:]`, which picks the
/// Trash of the item's volume, renames on a clash, and reports where the item went.
pub fn move_to_trash(path: &Path) -> io::Result<Option<TrashLocation>> {
    let path = path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "The Trash only takes paths that are valid Unicode.",
        )
    })?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let mut resulting: Option<objc2::rc::Retained<NSURL>> = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
        .map_err(|error| io::Error::other(error.localizedDescription().to_string()))?;
    let item = resulting
        .and_then(|url| url.path())
        .map(|path| PathBuf::from(path.to_string()));
    Ok(item.map(|item| TrashLocation { item, info: None }))
}
