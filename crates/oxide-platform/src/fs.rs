//! Files private to the user, and reads that cannot hang.
//!
//! "Private" means modes `0700`/`0600` on Unix; Windows keeps the ACLs of the user's profile, which
//! already make the Oxide home private.

use crate::diag;
use crate::imp::fs as imp;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// Creates the Oxide home `home` (and missing parents) and makes it private. On Unix the first run
/// in a home also tightens what an older version left in it; a path that refuses a change is
/// logged, never fatal: a looser mode must not stop Oxide from starting.
pub fn prepare_private_home(home: &Path) -> io::Result<()> {
    imp::prepare_private_home(home)
}

/// Creates `dir` and its missing parents; the new directories are private.
pub fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    imp::create_private_dir_all(dir)
}

/// Makes the existing directory `dir` private, whatever mode it was created with.
pub fn restrict_dir_to_owner(dir: &Path) -> io::Result<()> {
    imp::restrict_dir_to_owner(dir)
}

/// Creates (or truncates) `path` for writing; a new file is private.
pub fn create_private_file(path: &Path) -> io::Result<File> {
    imp::create_private_file(path)
}

/// Creates `path` for writing and fails if it exists; the new file is private.
pub fn create_new_private_file(path: &Path) -> io::Result<File> {
    imp::create_new_private_file(path)
}

/// Lets the owner run the file `path` (`0755` on Unix). Windows runs a file by its extension, so
/// there is nothing to change.
pub fn make_executable(path: &Path) -> io::Result<()> {
    imp::make_executable(path)
}

/// Opens `path` for reading without waiting for a writer, so a FIFO or a device cannot hang the
/// caller; the caller checks that it is a regular file.
pub fn open_nonblocking(path: &Path) -> io::Result<File> {
    imp::open_nonblocking(path)
}

/// An item [`move_to_trash`] moved to the system Trash: where it was, and, where the OS reports
/// it, where it is now, so [`restore_from_trash`] can put it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashedItem {
    original: PathBuf,
    location: Option<TrashLocation>,
}

impl TrashedItem {
    /// The path the item had before it was trashed.
    pub fn original(&self) -> &Path {
        &self.original
    }

    /// Whether [`restore_from_trash`] can put the item back: false on Windows, whose Recycle Bin
    /// does not report where a recycled item went (ADR-0031), and on macOS in the rare case where
    /// Finder trashes the item without reporting where it went.
    pub fn can_restore(&self) -> bool {
        self.location.is_some()
    }
}

/// Where an implementation put a trashed item. Built by the implementations only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashLocation {
    /// The item itself, inside the Trash.
    pub(crate) item: PathBuf,
    /// The record a Trash keeps beside the item (the `.trashinfo` file of a freedesktop Trash),
    /// removed when the item is put back.
    pub(crate) info: Option<PathBuf>,
}

/// Moves the file, symlink or folder at `path` to the system Trash, never deleting it itself: the
/// Trash of the user (macOS, through Finder's own call), the freedesktop.org Trash of the user's
/// home or of the item's volume (Linux), the Recycle Bin (Windows, where the system asks before
/// it deletes an item that cannot be recycled). A symlink is trashed, not what it points to. On
/// failure the item stays where it was.
pub fn move_to_trash(path: &Path) -> io::Result<TrashedItem> {
    let original = std::path::absolute(path)?;
    std::fs::symlink_metadata(&original)?;
    let location = imp::move_to_trash(&original)?;
    Ok(TrashedItem { original, location })
}

/// Puts a trashed item back at its original path. Refuses, leaving both untouched, when something
/// now exists at that path or when the OS cannot restore (see [`TrashedItem::can_restore`]).
pub fn restore_from_trash(item: &TrashedItem) -> io::Result<()> {
    let Some(location) = &item.location else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This system's Trash cannot put items back; restore it from the Recycle Bin.",
        ));
    };
    if std::fs::symlink_metadata(&item.original).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "Something named {} already exists there.",
                item.original
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
        ));
    }
    std::fs::rename(&location.item, &item.original)?;
    if let Some(info) = &location.info {
        diag::best_effort("remove the Trash record", std::fs::remove_file(info));
    }
    Ok(())
}
