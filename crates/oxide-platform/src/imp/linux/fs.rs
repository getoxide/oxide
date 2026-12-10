//! Shared with the other Unix implementation, plus the freedesktop.org Trash.

pub use crate::posix::fs::*;

use crate::freedesktop_trash::{encode_path, trash_into};
use crate::fs::TrashLocation;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

/// Trashes into the home Trash (`$XDG_DATA_HOME/Trash`) when the item is on the same volume,
/// else into `$topdir/.Trash-$uid` of the item's volume, as the Trash specification asks; the
/// home Trash records the absolute path, a volume Trash the path from the volume's root.
pub fn move_to_trash(path: &Path) -> io::Result<Option<TrashLocation>> {
    let device = std::fs::symlink_metadata(path)?.dev();
    let date = deletion_date();
    let home_trash = home_trash()?;
    create_private_dir_all(&home_trash)?;
    if std::fs::metadata(&home_trash)?.dev() == device {
        let recorded = encode_path(path.as_os_str().as_bytes());
        return trash_into(&home_trash, path, &recorded, &date).map(Some);
    }
    let top = volume_root(path, device)?;
    let trash = top.join(format!(".Trash-{}", user_id()));
    prepare_volume_trash(&trash)?;
    let relative = path
        .strip_prefix(&top)
        .map_err(|_| io::Error::other("The item is outside its own volume."))?;
    let recorded = encode_path(relative.as_os_str().as_bytes());
    trash_into(&trash, path, &recorded, &date).map(Some)
}

fn home_trash() -> io::Result<PathBuf> {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .map(|home| home.join(".local").join("share"))
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set."))?;
    Ok(data_home.join("Trash"))
}

/// The top folder of the volume holding `path`: the last ancestor on the same device.
fn volume_root(path: &Path, device: u64) -> io::Result<PathBuf> {
    let mut top = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "A volume root cannot be trashed.",
        )
    })?;
    while let Some(up) = top.parent() {
        if std::fs::metadata(up)?.dev() != device {
            break;
        }
        top = up;
    }
    Ok(top.to_path_buf())
}

/// Creates `$topdir/.Trash-$uid` private when missing; an existing one must be a real folder
/// owned by the user, never a symlink planted by someone else.
fn prepare_volume_trash(trash: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(trash) {
        Ok(meta) if meta.is_dir() && meta.uid() == user_id() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "This volume's Trash folder is not yours.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => create_private_dir_all(trash),
        Err(error) => Err(error),
    }
}

fn user_id() -> u32 {
    // SAFETY: `getuid` takes no arguments, cannot fail and touches no memory of ours.
    unsafe { libc::getuid() }
}

/// The local time now, as the Trash specification records it (`YYYY-MM-DDThh:mm:ss`).
fn deletion_date() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let now = libc::time_t::try_from(now).unwrap_or_default();
    // SAFETY: `libc::tm` holds integers and a nullable pointer, so all zeroes is a valid value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call, and `localtime_r` writes only into `tm`.
    let converted = unsafe { libc::localtime_r(&now, &mut tm) };
    if converted.is_null() {
        return "1970-01-01T00:00:00".to_string();
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}
